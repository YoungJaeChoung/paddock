//! Antigravity(agy)의 평문 기록(`transcript_full.jsonl`)을 차례 목록으로 읽는다. 모양은 Claude 기록용 `turns`와 같다.
//!
//! 순수 해석만 한다: 파일을 찾고 읽는 쪽(앱)이 파일 끝부분의 글자를 넘겨 준다. 뽑은 글은 메모리에만 두고 로그에 남기지 않는다.
use serde_json::Value;

use super::turns::Turn;

/// 사람 글의 `content`를 싸는 표지.
const USER_REQUEST_OPEN: &str = "<USER_REQUEST>";
const USER_REQUEST_CLOSE: &str = "</USER_REQUEST>";

/// 사람 글에서 `<USER_REQUEST>` 안쪽 글을 꺼낸다. 표지가 없으면 글 전체다.
fn request_of(content: &str) -> String {
    let inner = content.split_once(USER_REQUEST_OPEN).and_then(|(_, rest)| rest.split_once(USER_REQUEST_CLOSE));
    inner.map_or(content, |(inner, _)| inner).trim().to_string()
}

/// 열려 있던 차례를 닫는다: 그 뒤 마지막 AI 글 줄이 끝난 글(도구 호출 없이 `DONE`)이면 그 글이 답이다.
fn close_turn(
    turns: &mut Vec<Turn>,
    human: Option<String>,
    last_planner: Option<(String, bool)>,
) {
    if let Some(human) = human {
        // 빈 글은 답이 아니다.
        let answer = last_planner.filter(|(text, is_ended)| *is_ended && !text.is_empty()).map(|(text, _)| text);
        turns.push(Turn { human, answer });
    }
}

/// agy 기록 끝부분을 차례 목록으로 읽는다. 오래된 차례부터다.
///
/// 차례의 답은 다음 사람 글 앞의 마지막 `PLANNER_RESPONSE` 줄이 도구 호출 없이 `DONE`일 때 그 글이다. 일하는 중에 쓴 `DONE` 글도
/// 이 꼴이라 마지막 줄이 끝난 글이 아니거나 그 뒤에 도구 호출 줄이 오면 답이 없다(일하는 중). 마지막 차례의 답이 정말 끝났는지는
/// 터미널이 쉬는 중일 때만 믿는다(부르는 쪽의 몫이다). 사람 글이 읽은 범위에 없으면 어느 질문의 답인지 알 수 없어 빈 목록이다.
/// 도구 결과·시스템 글·체크포인트·오류 줄과 JSON이 아닌 줄(파일 끝에서 잘린 첫 줄 포함)은 건너뛴다.
///
/// Examples
/// --------
/// | 줄들 | 결과 |
/// |---|---|
/// | USER_INPUT Q · PLANNER(tool_calls) · GENERIC · PLANNER(글) | [Q / 글] |
/// | USER_INPUT Q · PLANNER(글) · PLANNER(tool_calls) | [Q / (없음)] |
/// | USER_INPUT Q1 · PLANNER(글) · USER_INPUT Q2 | [Q1 / 글, Q2 / (없음)] |
/// | PLANNER(글)만 (USER_INPUT 없음) | (빈 목록) |
pub fn agy_turns(jsonl_tail: &str) -> Vec<Turn> {
    let mut turns: Vec<Turn> = Vec::new();
    let mut human: Option<String> = None;
    // 마지막 사람 글 뒤의 마지막 AI 글 줄: (글, 끝난 글인가).
    let mut last_planner: Option<(String, bool)> = None;
    for raw in jsonl_tail.lines() {
        let Ok(line) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let content = line.get("content").and_then(Value::as_str).unwrap_or("");
        match line.get("type").and_then(Value::as_str) {
            Some("USER_INPUT") => {
                close_turn(&mut turns, human.take(), last_planner.take());
                human = Some(request_of(content));
            }
            Some("PLANNER_RESPONSE") => {
                let has_tool_calls = line.get("tool_calls").is_some_and(|calls| match calls {
                    Value::Array(calls) => !calls.is_empty(),
                    other => !other.is_null(),
                });
                let is_done = line.get("status").and_then(Value::as_str) == Some("DONE");
                last_planner = Some((content.trim().to_string(), is_done && !has_tool_calls));
            }
            _ => {}
        }
    }
    close_turn(&mut turns, human, last_planner);
    turns
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user_input(text: &str) -> String {
        serde_json::json!({"type": "USER_INPUT", "status": "DONE",
            "content": format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nnow\n</ADDITIONAL_METADATA>")})
        .to_string()
    }

    fn planner(
        text: &str,
        status: &str,
        with_tool: bool,
    ) -> String {
        let mut line = serde_json::json!({"type": "PLANNER_RESPONSE", "status": status, "content": text});
        if with_tool {
            line["tool_calls"] = serde_json::json!([{"name": "view_file"}]);
        }
        line.to_string()
    }

    fn turn(
        human: &str,
        answer: Option<&str>,
    ) -> Turn {
        Turn { human: human.into(), answer: answer.map(str::to_string) }
    }

    #[test]
    fn only_the_last_done_text_before_the_next_human_line_is_the_answer() {
        let lines = [
            user_input("q1"),
            planner("first look", "DONE", false),
            planner("", "DONE", true),
            planner("a1", "DONE", false),
            user_input("q2"),
            planner("working note", "DONE", false),
            planner("", "DONE", true),
        ]
        .join("\n");
        // q1의 답은 마지막 끝난 글이고, q2는 도구 호출로 끝나 아직 답이 없다.
        assert_eq!(agy_turns(&lines), vec![turn("q1", Some("a1")), turn("q2", None)]);
    }

    #[test]
    fn a_planner_line_that_is_not_done_is_not_an_answer() {
        let lines = [user_input("q"), planner("a", "DONE", false), planner("b", "RUNNING", false)].join("\n");
        assert_eq!(agy_turns(&lines), vec![turn("q", None)]);
    }

    #[test]
    fn without_a_human_line_in_the_range_the_list_is_empty() {
        assert!(agy_turns(&planner("an answer to a cut-off question", "DONE", false)).is_empty());
        assert!(agy_turns("").is_empty());
    }

    #[test]
    fn the_wrapper_is_removed_from_the_human_text() {
        let bare = serde_json::json!({"type": "USER_INPUT", "content": "  plain  "}).to_string();
        assert_eq!(
            agy_turns(&format!("{}\n{bare}", user_input("wrapped"))),
            vec![turn("wrapped", None), turn("plain", None)]
        );
    }

    #[test]
    fn a_final_empty_done_line_is_no_answer() {
        let lines = [user_input("q"), planner("real", "DONE", false), planner("", "DONE", false)].join("\n");
        assert_eq!(agy_turns(&lines), vec![turn("q", None)]);
    }
}
