//! 기록을 차례 목록(사람 글 하나와 그 뒤 끝난 AI 답)으로 읽는다. Claude 기록용이고 agy는 `agy_turns`가 같은 모양으로 읽는다.
//!
//! 순수 해석만 한다: 파일을 찾고 읽는 쪽(앱)이 파일 끝부분의 글자를 넘겨 준다. 뽑은 글은 메모리에만 두고 로그에 남기지 않는다.
use serde_json::Value;

use super::transcript::{Exchange, Message, earlier_within_caps, message_of_line, push_earlier};

/// 사람 글 하나와 그 뒤에 AI가 끝낸 답. 마지막 차례는 답이 아직 없을 수 있다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    /// 사람 글. 읽은 범위 앞쪽이 잘려 질문이 밖에 있으면 빈 글이다.
    pub human: String,
    /// 끝난 답. None이면 그 차례는 아직 끝나지 않았다.
    pub answer: Option<String>,
}

/// 쌓은 답 조각으로 열려 있던 차례를 닫는다. 사람 글도 답도 없으면 차례를 만들지 않는다.
fn close_turn(
    turns: &mut Vec<Turn>,
    human: Option<String>,
    answer_parts: &mut Vec<String>,
) {
    if human.is_some() || !answer_parts.is_empty() {
        let answer = (!answer_parts.is_empty()).then(|| answer_parts.join("\n\n"));
        turns.push(Turn { human: human.unwrap_or_default(), answer });
    }
    answer_parts.clear();
}

/// Claude 기록 끝부분을 차례 목록으로 읽는다. 오래된 차례부터다.
///
/// 소비처는 시작 창의 질문·답 채우기와 앞 대화 모으기, 그리고 보낸 글 뒤의 답 찾기다. 사람 글 판정은 `recent_messages`와 같다
/// (일하는 중에 친 대기열 글 포함, 이어 가기 요약·곁가지·끼워 넣은 글 제외).
/// 답은 `stop_reason`이 `end_turn`인 글만이고, 도구 호출이 나오면 그 앞에 모은 글은 비운다.
/// 사람 글이 아닌 `user` 줄(명령·알림·요약)이 끝난 답 뒤에 오면 그 답으로 차례를 닫아 지우지 않는다(도구 호출 뒤의 결과 줄은 답이 이미 비어 있어 차례가 열린 채다). 깨진 줄은 건너뛴다.
///
/// Examples
/// --------
/// | 줄들 | 결과 |
/// |---|---|
/// | user Q · assistant "보겠다" · tool 호출 · tool 결과 · assistant(end_turn) "답" | [Q / 답] |
/// | user Q1 · assistant(end_turn) A1 · user Q2 | [Q1 / A1, Q2 / (없음)] |
/// | user Q · tool 호출 · 대기열 사람 글 Q2 · assistant(end_turn) A | [Q / (없음), Q2 / A] |
/// | assistant(end_turn) A만 (질문이 읽은 범위 밖) | [(빈 글) / A] |
/// | (빈 입력) | (빈 목록) |
pub fn claude_turns(jsonl_tail: &str) -> Vec<Turn> {
    let mut turns: Vec<Turn> = Vec::new();
    let mut human: Option<String> = None;
    let mut answer_parts: Vec<String> = Vec::new();
    let flag = |line: &Value, key: &str| line.get(key).and_then(Value::as_bool).unwrap_or(false);
    for raw in jsonl_tail.lines() {
        let Ok(line) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        match line.get("type").and_then(Value::as_str) {
            // 곁가지 대화의 줄은 이 대화의 흐름이 아니다.
            Some("user") if flag(&line, "isSidechain") => {}
            Some("user" | "attachment") => match message_of_line(&line) {
                Some(message) => {
                    // 이전 차례는 이제 마지막이 아니므로 닫는다.
                    close_turn(&mut turns, human.take(), &mut answer_parts);
                    human = Some(message.text);
                }
                // 사람이 친 글이 아닌 `user` 줄(명령·알림)이 끝난 답 뒤에 오면 그 답으로 차례를 닫는다. 사람이 아닌 `attachment` 줄은 흐름과 무관하다.
                None if line.get("type").and_then(Value::as_str) == Some("user") && !answer_parts.is_empty() => {
                    close_turn(&mut turns, human.take(), &mut answer_parts);
                }
                None => {}
            },
            Some("assistant") => {
                let is_side = flag(&line, "isMeta") || flag(&line, "isSidechain");
                let message = line.get("message");
                // 턴이 끝난 글만 답이다. stop_reason 칸이 없는 옛 기록은 끝났는지 알 수 없어 답이 비는 쪽으로 둔다.
                let is_ended =
                    message.and_then(|message| message.get("stop_reason")).and_then(Value::as_str) == Some("end_turn");
                let blocks: Vec<&Value> = match message.and_then(|message| message.get("content")) {
                    Some(Value::Array(blocks)) if !is_side => blocks.iter().collect(),
                    _ => Vec::new(),
                };
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let text = block.get("text").and_then(Value::as_str).unwrap_or("").trim();
                            if is_ended && !text.is_empty() {
                                answer_parts.push(text.to_string());
                            }
                        }
                        Some("tool_use") => answer_parts.clear(),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    close_turn(&mut turns, human, &mut answer_parts);
    turns
}

/// 차례 목록의 마지막 차례를 마지막 질문과 답으로, 그 앞 차례들을 앞 대화로 바꾼다. 차례가 없으면 빈 `Exchange`다.
///
/// 질문과 답은 자르지 않고, 앞 대화는 `earlier_within_caps`의 상한에 맞춘다. 답이 없는 앞 차례는 질문만 남는다.
pub fn exchange_of(turns: &[Turn]) -> Exchange {
    let mut exchange = Exchange::default();
    if let Some((last, before)) = turns.split_last() {
        let mut history: Vec<Message> = Vec::new();
        for turn in before {
            push_earlier(&mut history, &turn.human, turn.answer.as_deref().unwrap_or(""));
        }
        exchange = Exchange {
            question: last.human.clone(),
            answer: last.answer.clone().unwrap_or_default(),
            earlier: earlier_within_caps(history),
        };
    }
    exchange
}

/// 차례 목록을 말 목록으로 편다: 차례마다 사람 글, 그 뒤 끝난 답. 빈 글은 건너뛴다.
pub fn messages_of(turns: &[Turn]) -> Vec<Message> {
    let mut messages: Vec<Message> = Vec::new();
    for turn in turns {
        push_earlier(&mut messages, &turn.human, turn.answer.as_deref().unwrap_or(""));
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::super::transcript::Speaker;
    use super::*;

    fn user(text: &str) -> String {
        serde_json::json!({"type": "user", "message": {"role": "user", "content": text}}).to_string()
    }

    fn ended(text: &str) -> String {
        serde_json::json!({"type": "assistant", "message": {"role": "assistant", "stop_reason": "end_turn",
            "content": [{"type": "text", "text": text}]}})
        .to_string()
    }

    fn tool_use() -> String {
        serde_json::json!({"type": "assistant", "message": {"role": "assistant",
            "content": [{"type": "tool_use", "id": "t", "name": "Read", "input": {}}]}})
        .to_string()
    }

    fn turn(
        human: &str,
        answer: Option<&str>,
    ) -> Turn {
        Turn { human: human.into(), answer: answer.map(str::to_string) }
    }

    #[test]
    fn each_human_line_starts_a_turn_and_only_an_ended_answer_closes_it() {
        let lines = [user("q1"), ended("a1"), user("q2"), tool_use(), user("q3")].join("\n");
        assert_eq!(claude_turns(&lines), vec![turn("q1", Some("a1")), turn("q2", None), turn("q3", None)]);
        assert!(claude_turns("").is_empty());
    }

    #[test]
    fn a_queued_human_line_starts_the_next_turn_and_the_answer_after_it_belongs_to_it() {
        let queued = serde_json::json!({"type": "attachment", "attachment": {"type": "queued_command",
            "origin": {"kind": "human"}, "commandMode": "prompt", "prompt": "q2"}})
        .to_string();
        let lines = [user("q1"), tool_use(), queued, ended("a")].join("\n");
        assert_eq!(claude_turns(&lines), vec![turn("q1", None), turn("q2", Some("a"))]);
    }

    #[test]
    fn an_answer_whose_question_is_outside_the_range_has_an_empty_human() {
        assert_eq!(claude_turns(&ended("a")), vec![turn("", Some("a"))]);
    }

    #[test]
    fn exchange_of_splits_the_last_turn_from_the_earlier_ones() {
        let turns = vec![turn("q1", Some("a1")), turn("q2", None), turn("q3", Some("a3"))];
        let got = exchange_of(&turns);
        assert_eq!((got.question.as_str(), got.answer.as_str()), ("q3", "a3"));
        assert_eq!(
            got.earlier,
            vec![
                Message { speaker: Speaker::User, text: "q1".into() },
                Message { speaker: Speaker::Assistant, text: "a1".into() },
                Message { speaker: Speaker::User, text: "q2".into() },
            ]
        );
        assert_eq!(exchange_of(&[]), Exchange::default());
    }

    #[test]
    fn messages_of_lists_human_then_answer_per_turn() {
        let got = messages_of(&[turn("q1", Some("a1")), turn("q2", None)]);
        assert_eq!(got.iter().map(|message| message.text.as_str()).collect::<Vec<_>>(), vec!["q1", "a1", "q2"]);
    }

    fn command_line() -> String {
        user("<command-name>/cost</command-name>")
    }

    fn meta_line() -> String {
        serde_json::json!({"type": "user", "isMeta": true, "message": {"role": "user", "content": "Caveat"}})
            .to_string()
    }

    #[test]
    fn an_ended_answer_survives_a_command_or_notice_line_after_it() {
        let lines = [user("q1"), ended("a1"), user("q2"), ended("a2"), meta_line(), command_line()].join("\n");
        let turns = claude_turns(&lines);
        assert_eq!(turns, vec![turn("q1", Some("a1")), turn("q2", Some("a2"))]);
    }

    #[test]
    fn a_command_line_after_a_tool_call_still_leaves_the_turn_open_for_the_final_answer() {
        let lines = [user("q"), tool_use(), command_line(), ended("a")].join("\n");
        assert_eq!(claude_turns(&lines), vec![turn("q", Some("a"))]);
    }
}
