//! Claude 기록(JSONL)의 끝부분에서 문제 글 미리 채움과 최근 대화를 뽑는다.
//!
//! 순수 해석만 한다: 파일을 찾고 읽는 쪽(앱)이 파일 끝부분의 글자를 넘겨 준다. 뽑은 글은 메모리에만 두고 로그에 남기지 않는다.
use serde_json::Value;

use super::rules::{CheckRules, ShareRules};
use super::turns::{claude_turns, exchange_of};

/// 기록 한 건의 말한 쪽.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speaker {
    User,
    Assistant,
}

/// 사용자 또는 AI가 한 말 한 건. 도구 호출·결과·생각은 담지 않는다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub speaker: Speaker,
    pub text: String,
}

/// 사용자가 친 글이 아니라 시스템이 끼워 넣은 글의 시작 글자들.
const INJECTED_PREFIXES: [&str; 11] = [
    "<system-reminder>",
    "<command-name>",
    "<command-message>",
    "<command-args>",
    "<local-command-",
    "<bash-input>",
    "<bash-stdout>",
    "<bash-stderr>",
    "<task-notification>",
    "<user-prompt-submit-hook>",
    "[Request interrupted",
];

/// 글을 `max_chars`자로 자른다. 잘렸으면 끝에 `…`를 붙인다.
pub(super) fn clip(
    text: &str,
    max_chars: usize,
) -> String {
    let mut clipped: String = text.chars().take(max_chars).collect();
    if text.chars().nth(max_chars).is_some() {
        clipped.push('\u{2026}');
    }
    clipped
}

/// 일하는 중에 친 사람 글(`attachment` 줄의 대기열 명령)의 글. 사람이 친 일반 입력이 아니면 None이다.
///
/// AI가 일하는 동안 친 글은 `user` 줄이 아니라 이 줄로만 남는다. 작업 알림 같은 사람이 아닌 대기열 명령이 훨씬 많아 `origin.kind`가 `human`인 것만 읽는다.
fn queued_human_text(line: &Value) -> Option<&str> {
    let attachment = line.get("attachment")?;
    let is_human_prompt = attachment.get("type").and_then(Value::as_str) == Some("queued_command")
        && attachment.get("commandMode").and_then(Value::as_str) == Some("prompt")
        && attachment.get("origin").and_then(|origin| origin.get("kind")).and_then(Value::as_str) == Some("human");
    attachment.get("prompt").and_then(Value::as_str).filter(|_| is_human_prompt)
}

/// 한 줄(JSON 객체)의 글 부분. 말이 아닌 줄(도구 결과만 있는 줄·요약·메타·곁가지 대화·이어 가기 요약)이면 None이다.
///
/// 사람 글에는 일하는 중에 친 대기열 글(`attachment` 줄)도 든다.
pub(super) fn message_of_line(line: &Value) -> Option<Message> {
    let line_type = line.get("type").and_then(Value::as_str);
    let speaker = match line_type {
        Some("user" | "attachment") => Some(Speaker::User),
        Some("assistant") => Some(Speaker::Assistant),
        _ => None,
    };
    let flag = |key: &str| line.get(key).and_then(Value::as_bool).unwrap_or(false);
    // origin이 있는 판은 사람이 친 글만 `human`이다. 없는 옛 판은 글 앞머리로만 거른다.
    let is_human_or_unmarked = line
        .get("origin")
        .and_then(|origin| origin.get("kind"))
        .and_then(Value::as_str)
        .is_none_or(|kind| kind == "human");

    let mut message = None;
    if let Some(speaker) =
        speaker.filter(|_| !flag("isMeta") && !flag("isSidechain") && !flag("isCompactSummary") && is_human_or_unmarked)
    {
        let content = line.get("message").and_then(|message| message.get("content"));
        let text = match content {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Array(blocks)) => blocks
                .iter()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n\n"),
            _ => queued_human_text(line).map(str::to_string).unwrap_or_default(),
        };
        let text = text.trim();
        let is_injected = INJECTED_PREFIXES.iter().any(|prefix| text.starts_with(prefix));
        if !text.is_empty() && !is_injected {
            message = Some(Message { speaker, text: text.to_string() });
        }
    }
    message
}

/// 기록 끝부분에서 사용자·AI가 한 말을 시간순으로 최근 `n_messages`건 뽑는다. 한 건은 `N_CHARS_MESSAGE`자까지다.
///
/// 시작 창의 `last 6 messages`와 문제 글 미리 채움이 소비한다. 파일 끝만 읽어 첫 줄이 잘려 있어도
/// 깨진 줄은 건너뛴다. 도구 호출·결과·생각, 시스템이 끼워 넣은 글, 메타 줄, 곁가지 대화는 말로 치지 않는다.
/// 이어진 AI 글(도구 호출 사이사이에 줄마다 나뉘어 기록된다)은 한 건으로 합친다. 말이 없으면 빈 목록이다.
///
/// Examples
/// --------
/// | 줄들                                           | n_messages | 결과                        |
/// |------------------------------------------------|------------|-----------------------------|
/// | (잘린 줄) · user 글 · assistant 글             | 6          | [user, assistant]           |
/// | user · assistant 글 · assistant 글 · tool 결과 | 6          | [user, assistant(둘을 합침)] |
/// | user 글 3건                                    | 2          | 마지막 2건                  |
/// | 시스템 알림만 있는 user 줄                     | 6          | (빈 목록)                   |
pub fn recent_messages(
    jsonl_tail: &str,
    n_messages: usize,
) -> Vec<Message> {
    let mut messages: Vec<Message> = Vec::new();
    for raw in jsonl_tail.lines() {
        // 파일 끝에서 잘려 시작한 첫 줄과 깨진 줄은 JSON이 아니라 건너뛴다.
        let Ok(line) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        if let Some(message) = message_of_line(&line) {
            match messages.last_mut() {
                Some(last) if last.speaker == Speaker::Assistant && message.speaker == Speaker::Assistant => {
                    last.text.push_str("\n\n");
                    last.text.push_str(&message.text);
                }
                _ => messages.push(message),
            }
        }
    }
    let n_skip = messages.len().saturating_sub(n_messages);
    messages
        .into_iter()
        .skip(n_skip)
        .map(|message| Message { text: clip(&message.text, ShareRules::N_CHARS_MESSAGE), ..message })
        .collect()
}

/// 시작 창의 `What you asked` 입력칸을 미리 채울 글: 마지막 사용자 글. 사용자 글이 없으면 빈 글이다.
///
/// Examples
/// --------
/// | 말들                      | 결과          |
/// |---------------------------|---------------|
/// | user A · assistant · user B | B           |
/// | assistant만               | (빈 글)       |
/// | (없음)                    | (빈 글)       |
pub fn problem_prefill(messages: &[Message]) -> String {
    messages
        .iter()
        .rev()
        .find(|message| message.speaker == Speaker::User)
        .map_or_else(String::new, |message| message.text.clone())
}

/// 대화의 마지막 질문과 그 질문에 AI가 끝낸 답, 그리고 그 앞의 말. 못 찾은 쪽은 빈 글이다. 질문과 답은 자르지 않는다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Exchange {
    pub question: String,
    pub answer: String,
    /// 마지막 질문과 답 앞의 말(사람 글과 끝난 AI 답), 오래된 것부터. `CheckRules`의 건수·글자 수 상한 안이고 마지막 질문과 답은 들어 있지 않다.
    pub earlier: Vec<Message>,
}

/// 말 목록을 상한에 맞춘다: 가장 최근 `n_max`건만 남기고, 한 건은 `n_chars_each`자로 자르고,
/// 글자 수 합이 `n_chars_total`을 넘으면 오래된 것부터 뺀다.
///
/// Examples
/// --------
/// | 후보                       | n_max | n_chars_each | n_chars_total | 결과                       |
/// |----------------------------|-------|--------------|---------------|----------------------------|
/// | 12건                       | 10    | 2,000        | 16,000        | 마지막 10건                |
/// | 3,000자 한 건              | 10    | 2,000        | 16,000        | 2,000자와 `…`             |
/// | 2,000자 10건(합 20,000자)  | 10    | 2,000        | 16,000        | 가장 최근 8건(합 16,000자) |
/// | (없음)                     | 10    | 2,000        | 16,000        | (빈 목록)                  |
pub(super) fn within_caps(
    messages: Vec<Message>,
    n_max: usize,
    n_chars_each: usize,
    n_chars_total: usize,
) -> Vec<Message> {
    within_caps_with_last(messages, n_max, n_chars_each, n_chars_each, n_chars_total)
}

/// `within_caps`와 같되 가장 최근 말 한 건만 `n_chars_last`자까지 남긴다.
pub(super) fn within_caps_with_last(
    messages: Vec<Message>,
    n_max: usize,
    n_chars_each: usize,
    n_chars_last: usize,
    n_chars_total: usize,
) -> Vec<Message> {
    let n_skip = messages.len().saturating_sub(n_max);
    let kept_len = messages.len().saturating_sub(n_skip);
    let mut kept: Vec<Message> = messages
        .into_iter()
        .skip(n_skip)
        .enumerate()
        .map(|(index, message)| {
            let cap = if index + 1 == kept_len { n_chars_last } else { n_chars_each };
            Message { text: clip(&message.text, cap), ..message }
        })
        .collect();
    let mut n_chars: usize = kept.iter().map(|message| message.text.chars().count()).sum();
    let mut n_dropped = 0;
    while n_chars > n_chars_total && n_dropped < kept.len() {
        n_chars -= kept[n_dropped].text.chars().count();
        n_dropped += 1;
    }
    kept.drain(..n_dropped);
    kept
}

/// 앞 대화 후보를 상한에 맞춘다: 가장 최근 `N_MESSAGES_EARLIER`건만 남기고, 한 건은 `N_CHARS_EARLIER_MESSAGE`자로 자르고,
/// 글자 수 합이 `N_CHARS_EARLIER_TOTAL`을 넘으면 오래된 것부터 뺀다.
///
/// Examples
/// --------
/// | 후보                       | 결과                              |
/// |----------------------------|-----------------------------------|
/// | 12건                       | 마지막 10건                       |
/// | 3,000자 한 건              | 2,000자와 `…`                     |
/// | 2,000자 10건(합 20,000자)  | 가장 최근 8건(합 16,000자)        |
/// | (없음)                     | (빈 목록)                         |
pub fn earlier_within_caps(history: Vec<Message>) -> Vec<Message> {
    within_caps(
        history,
        CheckRules::N_MESSAGES_EARLIER,
        CheckRules::N_CHARS_EARLIER_MESSAGE,
        CheckRules::N_CHARS_EARLIER_TOTAL,
    )
}

/// 끝난 질문 하나를 앞 대화 후보에 옮긴다: 질문이 있으면 사람 글, 답이 비지 않았으면 AI 글.
pub(super) fn push_earlier(
    history: &mut Vec<Message>,
    question: &str,
    answer: &str,
) {
    if !question.is_empty() {
        history.push(Message { speaker: Speaker::User, text: question.to_string() });
    }
    if !answer.is_empty() {
        history.push(Message { speaker: Speaker::Assistant, text: answer.to_string() });
    }
}

/// 기록 끝부분에서 마지막 사람 글과, 그 뒤에 AI가 마지막 도구 호출 다음에 턴을 끝내며(`stop_reason`이 `end_turn`) 쓴 글 묶음을 뽑는다.
///
/// 시작 창의 `What you asked`와 `Answer to check` 입력칸을 미리 채우고, 그 앞의 말(`earlier`)을 함께 넘길 대화로 모으는 데 쓴다. 도구 호출 앞의 "이제 X를 보겠다" 같은 중간 글은
/// 답이 아니므로 마지막 도구 호출 앞의 글은 버린다. 마지막 사람 글 뒤에 끝난 답이 아직 없으면(AI가 일하는 중이면) 답은 빈 글이다.
/// 사람 글 판정은 `recent_messages`와 같고(일하는 중에 친 대기열 글 포함, 이어 가기 요약은 제외), 사람 글이 아닌 줄(명령·알림)이 답 뒤에 오면 그 답으로 차례를 닫아 마지막 끝난 답으로 남긴다.
/// 일하는 중에 친 글 뒤의 답은 그 글의 답이다.
/// 앞 대화는 같은 읽기 한 번에서 같은 규칙으로 모으므로 마지막 질문·답과 어긋나지 않는다. 깨진 줄(파일 끝에서 잘린 첫 줄 포함)은 건너뛰고, 빈 입력은 모두 빈 글이다.
///
/// Examples
/// --------
/// | 줄들 | 결과 |
/// |---|---|
/// | user Q · assistant "보겠다" · tool 호출 · tool 결과 · assistant "답" | Q / 답 |
/// | user Q · assistant 글 두 블록(도구 호출 없음) | Q / 두 블록을 빈 줄로 이은 글 |
/// | user Q · assistant 글 · tool 호출 | Q / (빈 글) |
/// | user Q1 · assistant A1 · user Q2 | Q2 / (빈 글) |
/// | (빈 입력) | (빈 글) / (빈 글) |
pub fn last_exchange(jsonl_tail: &str) -> Exchange {
    exchange_of(&claude_turns(jsonl_tail))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(text: &str) -> String {
        serde_json::json!({"type": "user", "message": {"role": "user", "content": text}}).to_string()
    }

    fn assistant(blocks: Value) -> String {
        serde_json::json!({"type": "assistant", "message": {"role": "assistant", "content": blocks}}).to_string()
    }

    fn text_block(text: &str) -> Value {
        serde_json::json!([{"type": "text", "text": text}])
    }

    fn tail(lines: &[String]) -> String {
        lines.join("\n")
    }

    #[test]
    fn broken_first_line_is_skipped() {
        let lines = vec![
            "ssage\":{\"role\":\"user\",\"content\":\"cut\"}}".to_string(),
            user("q1"),
            assistant(text_block("a1")),
        ];
        let got = recent_messages(&tail(&lines), 6);
        assert_eq!(
            got,
            vec![
                Message { speaker: Speaker::User, text: "q1".into() },
                Message { speaker: Speaker::Assistant, text: "a1".into() },
            ]
        );
    }

    #[test]
    fn tool_calls_results_and_thinking_are_excluded() {
        let tool_use = assistant(serde_json::json!([{"type": "tool_use", "id": "t", "name": "Read", "input": {}}]));
        let thinking = assistant(serde_json::json!([{"type": "thinking", "thinking": "hmm"}]));
        let tool_result = serde_json::json!({"type": "user", "message": {"role": "user",
            "content": [{"type": "tool_result", "tool_use_id": "t", "content": "file body"}]}})
        .to_string();
        let lines = vec![user("q1"), tool_use, tool_result, thinking, assistant(text_block("a1"))];
        let got = recent_messages(&tail(&lines), 6);
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].text, "a1");
    }

    #[test]
    fn consecutive_assistant_text_is_merged() {
        let tool_use = assistant(serde_json::json!([{"type": "tool_use", "id": "t", "name": "Read", "input": {}}]));
        let lines = vec![user("q"), assistant(text_block("part one")), tool_use, assistant(text_block("part two"))];
        let got = recent_messages(&tail(&lines), 6);
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].text, "part one\n\npart two");
    }

    #[test]
    fn injected_meta_sidechain_and_non_human_lines_are_not_user_words() {
        let reminder = user("<system-reminder>\nnoise\n</system-reminder>");
        let command = user("<command-name>/clear</command-name>");
        let interrupted = user("[Request interrupted by user]");
        let meta =
            serde_json::json!({"type": "user", "isMeta": true, "message": {"role": "user", "content": "meta text"}})
                .to_string();
        let side = serde_json::json!({"type": "user", "isSidechain": true, "message": {"role": "user", "content": "side text"}}).to_string();
        let agent = serde_json::json!({"type": "user", "origin": {"kind": "task-notification"},
            "message": {"role": "user", "content": "from a task"}})
        .to_string();
        let human = serde_json::json!({"type": "user", "origin": {"kind": "human"},
            "message": {"role": "user", "content": "real question"}})
        .to_string();
        let summary = serde_json::json!({"type": "summary", "summary": "s", "leafUuid": "x"}).to_string();
        let lines = vec![reminder, command, interrupted, meta, side, agent, summary, human];
        let got = recent_messages(&tail(&lines), 6);
        assert_eq!(got, vec![Message { speaker: Speaker::User, text: "real question".into() }]);
    }

    #[test]
    fn keeps_only_the_latest_n_messages() {
        let lines = vec![user("q1"), assistant(text_block("a1")), user("q2"), assistant(text_block("a2")), user("q3")];
        let got = recent_messages(&tail(&lines), 2);
        assert_eq!(got.iter().map(|message| message.text.as_str()).collect::<Vec<_>>(), vec!["a2", "q3"]);
    }

    #[test]
    fn long_message_is_clipped_with_ellipsis() {
        let long = "가".repeat(ShareRules::N_CHARS_MESSAGE + 5);
        let exact = "나".repeat(ShareRules::N_CHARS_MESSAGE);
        let got = recent_messages(&tail(&[user(&long), assistant(text_block(&exact))]), 6);
        assert_eq!(got[0].text.chars().count(), ShareRules::N_CHARS_MESSAGE + 1);
        assert!(got[0].text.ends_with('\u{2026}'));
        assert_eq!(got[1].text, exact);
    }

    #[test]
    fn empty_input_gives_empty_list() {
        assert!(recent_messages("", 6).is_empty());
        assert!(recent_messages("not json\n{\"type\":", 6).is_empty());
    }

    #[test]
    fn problem_prefill_is_last_user_message() {
        let lines = vec![user("first"), assistant(text_block("a")), user("second"), assistant(text_block("b"))];
        let messages = recent_messages(&tail(&lines), 6);
        assert_eq!(problem_prefill(&messages), "second");
        assert_eq!(problem_prefill(&[]), "");
        assert_eq!(problem_prefill(&messages[1..2]), "");
    }

    /// 턴이 끝난 AI 글 줄(`stop_reason`이 `end_turn`).
    fn ended(blocks: Value) -> String {
        serde_json::json!({"type": "assistant", "message": {"role": "assistant", "stop_reason": "end_turn", "content": blocks}})
            .to_string()
    }

    fn tool_use() -> String {
        assistant(serde_json::json!([{"type": "tool_use", "id": "t", "name": "Read", "input": {}}]))
    }

    #[test]
    fn exchange_answer_is_the_text_after_the_last_tool_call() {
        let lines = vec![
            user("why slow?"),
            assistant(text_block("Let me read the file.")),
            tool_use(),
            assistant(text_block("Now the other one.")),
            tool_use(),
            ended(text_block("It is the cache.")),
        ];
        let got = last_exchange(&tail(&lines));
        assert_eq!(
            got,
            Exchange { question: "why slow?".into(), answer: "It is the cache.".into(), ..Default::default() }
        );
    }

    #[test]
    fn exchange_answer_joins_text_blocks_with_a_blank_line() {
        let two_blocks = serde_json::json!([{"type": "text", "text": "first"}, {"type": "text", "text": "second"}]);
        let lines =
            vec![user("q"), assistant(text_block("before")), tool_use(), ended(two_blocks), ended(text_block("third"))];
        assert_eq!(last_exchange(&tail(&lines)).answer, "first\n\nsecond\n\nthird");
    }

    #[test]
    fn exchange_without_an_ended_answer_has_an_empty_answer() {
        let working = vec![user("q"), assistant(text_block("I will look.")), tool_use()];
        assert_eq!(
            last_exchange(&tail(&working)),
            Exchange { question: "q".into(), answer: String::new(), ..Default::default() }
        );
        let new_question = vec![user("q1"), ended(text_block("a1")), user("q2")];
        let got = last_exchange(&tail(&new_question));
        assert_eq!((got.question.as_str(), got.answer.as_str()), ("q2", ""));
    }

    #[test]
    fn exchange_ignores_non_human_lines_and_keeps_long_answers_whole() {
        let reminder = user("<system-reminder>\nnoise\n</system-reminder>");
        let tool_result = serde_json::json!({"type": "user", "message": {"role": "user",
            "content": [{"type": "tool_result", "tool_use_id": "t", "content": "file body"}]}})
        .to_string();
        let side = serde_json::json!({"type": "assistant", "isSidechain": true,
            "message": {"role": "assistant", "content": [{"type": "text", "text": "sub agent"}]}})
        .to_string();
        let long = "x".repeat(3_000);
        let lines = vec![user("q"), reminder, tool_use(), tool_result, side, ended(text_block(&long))];
        let got = last_exchange(&tail(&lines));
        assert_eq!(got.question, "q");
        assert_eq!(got.answer.len(), 3_000);
    }

    #[test]
    fn exchange_skips_a_broken_first_line_and_reads_empty_input() {
        let lines = vec!["ssage\":{\"cut\"}}".to_string(), user("q"), ended(text_block("a"))];
        assert_eq!(
            last_exchange(&tail(&lines)),
            Exchange { question: "q".into(), answer: "a".into(), ..Default::default() }
        );
        assert_eq!(last_exchange(""), Exchange::default());
    }

    #[test]
    fn exchange_answer_needs_an_end_turn_stop_reason() {
        let stopped = |reason: Value| {
            serde_json::json!({"type": "assistant", "message": {"role": "assistant", "stop_reason": reason,
                "content": [{"type": "text", "text": "a"}]}})
            .to_string()
        };
        for (reason, answer) in [
            (Value::Null, ""),
            (Value::String("tool_use".into()), ""),
            (Value::String("max_tokens".into()), ""),
            (Value::String("end_turn".into()), "a"),
        ] {
            let got = last_exchange(&tail(&[user("q"), stopped(reason.clone())]));
            assert_eq!(got.answer, answer, "{reason}");
        }
        // stop_reason 칸이 없는 옛 기록에서는 답이 비는 쪽이다.
        let old = tail(&[user("q"), assistant(text_block("a"))]);
        assert_eq!(last_exchange(&old), Exchange { question: "q".into(), answer: String::new(), ..Default::default() });
    }

    #[test]
    fn exchange_skips_a_compact_summary_and_keeps_the_answer_on_filtered_human_lines() {
        let summary = serde_json::json!({"type": "user", "isCompactSummary": true,
            "message": {"role": "user", "content": "This session is being continued from a previous conversation"}})
        .to_string();
        let got = last_exchange(&tail(&[summary.clone(), user("q"), ended(text_block("a"))]));
        assert_eq!(got, Exchange { question: "q".into(), answer: "a".into(), ..Default::default() });
        // 요약만 있으면 질문이 아니다.
        assert_eq!(last_exchange(&tail(std::slice::from_ref(&summary))), Exchange::default());
        // 답 뒤에 걸러진 사람 줄(명령·알림)이 와도 그 답은 마지막 끝난 답으로 남는다.
        let reminder = user("<system-reminder>\nnoise\n</system-reminder>");
        for filtered in [reminder, summary] {
            let got = last_exchange(&tail(&[user("q"), ended(text_block("a")), filtered]));
            assert_eq!(got, Exchange { question: "q".into(), answer: "a".into(), ..Default::default() });
        }
        // 곁가지 대화의 줄은 답을 비우지 않는다.
        let side = serde_json::json!({"type": "user", "isSidechain": true,
            "message": {"role": "user", "content": "sub task"}})
        .to_string();
        let got = last_exchange(&tail(&[user("q"), ended(text_block("a")), side]));
        assert_eq!(got, Exchange { question: "q".into(), answer: "a".into(), ..Default::default() });
    }

    // -- 대기열에 든 사람 글 --

    /// 일하는 중에 친 글: `attachment` 줄로만 남는다. `kind`가 사람인지에 따라 읽는 쪽이 갈린다.
    fn queued(
        kind: &str,
        text: &str,
    ) -> String {
        serde_json::json!({"type": "attachment", "isSidechain": false, "attachment": {"type": "queued_command",
            "origin": {"kind": kind}, "commandMode": "prompt", "prompt": text}})
        .to_string()
    }

    #[test]
    fn a_human_queued_command_is_a_user_message() {
        let lines = vec![user("q1"), tool_use(), queued("human", "also check b"), ended(text_block("a"))];
        let got = recent_messages(&tail(&lines), 6);
        assert_eq!(
            got,
            vec![say(Speaker::User, "q1"), say(Speaker::User, "also check b"), say(Speaker::Assistant, "a"),]
        );
    }

    #[test]
    fn a_queued_command_that_is_not_human_is_dropped() {
        let notification = queued("task-notification", "background task finished");
        let no_origin = serde_json::json!({"type": "attachment", "attachment": {"type": "queued_command",
            "commandMode": "prompt", "prompt": "no origin"}})
        .to_string();
        let other_kind = serde_json::json!({"type": "attachment", "attachment": {"type": "hook_success",
            "origin": {"kind": "human"}, "prompt": "not queued"}})
        .to_string();
        let lines = vec![user("q"), notification, no_origin, other_kind, ended(text_block("a"))];
        let got = recent_messages(&tail(&lines), 6);
        assert_eq!(got, vec![say(Speaker::User, "q"), say(Speaker::Assistant, "a")]);
        // 사람이 아닌 대기열 줄은 답을 비우지도 새 질문이 되지도 않는다.
        let got = last_exchange(&tail(&[user("q"), ended(text_block("a")), queued("task-notification", "done")]));
        assert_eq!((got.question.as_str(), got.answer.as_str()), ("q", "a"));
    }

    #[test]
    fn a_compact_summary_is_not_a_recent_message() {
        let summary = serde_json::json!({"type": "user", "isCompactSummary": true,
            "message": {"role": "user", "content": "This session is being continued from a previous conversation"}})
        .to_string();
        let lines = vec![summary, user("q"), ended(text_block("a"))];
        let got = recent_messages(&tail(&lines), 6);
        assert_eq!(got, vec![say(Speaker::User, "q"), say(Speaker::Assistant, "a")]);
    }

    #[test]
    fn a_human_queued_while_the_ai_works_is_the_next_question() {
        let lines = vec![user("q1"), tool_use(), queued("human", "q2 typed while working"), ended(text_block("a"))];
        let got = last_exchange(&tail(&lines));
        assert_eq!((got.question.as_str(), got.answer.as_str()), ("q2 typed while working", "a"));
        assert_eq!(got.earlier, vec![say(Speaker::User, "q1")]);
    }

    // -- 앞 대화(마지막 질문과 답 앞의 말) --

    fn say(
        speaker: Speaker,
        text: &str,
    ) -> Message {
        Message { speaker, text: text.into() }
    }

    #[test]
    fn earlier_has_the_questions_and_finished_answers_before_the_last_exchange_and_never_repeats_it() {
        let lines = vec![
            user("q1"),
            assistant(text_block("pointing at a file")),
            tool_use(),
            ended(text_block("a1")),
            user("q2"),
            ended(text_block("a2")),
            user("q3"),
            ended(text_block("a3")),
        ];
        let got = last_exchange(&tail(&lines));
        assert_eq!((got.question.as_str(), got.answer.as_str()), ("q3", "a3"));
        assert_eq!(
            got.earlier,
            vec![
                say(Speaker::User, "q1"),
                say(Speaker::Assistant, "a1"),
                say(Speaker::User, "q2"),
                say(Speaker::Assistant, "a2"),
            ]
        );
    }

    #[test]
    fn earlier_skips_what_the_last_exchange_skips() {
        let reminder = user("<system-reminder>\nnoise\n</system-reminder>");
        let sidechain = serde_json::json!({"type": "user", "isSidechain": true,
            "message": {"role": "user", "content": "side question"}})
        .to_string();
        let summary = serde_json::json!({"type": "user", "isCompactSummary": true,
            "message": {"role": "user", "content": "summary of the old chat"}})
        .to_string();
        let thinking = assistant(serde_json::json!([{"type": "thinking", "thinking": "hmm"}]));
        let lines = vec![
            summary,
            user("q1"),
            thinking,
            reminder,
            sidechain,
            ended(text_block("a1")),
            user("q2"),
            ended(text_block("a2")),
        ];
        let got = last_exchange(&tail(&lines));
        assert_eq!(got.earlier, vec![say(Speaker::User, "q1"), say(Speaker::Assistant, "a1")]);
        assert_eq!((got.question.as_str(), got.answer.as_str()), ("q2", "a2"));
    }

    #[test]
    fn earlier_leaves_out_a_question_that_was_never_answered() {
        let lines = vec![user("q1"), tool_use(), user("q2"), ended(text_block("a2"))];
        let got = last_exchange(&tail(&lines));
        assert_eq!(got.earlier, vec![say(Speaker::User, "q1")]);
    }

    #[test]
    fn earlier_is_empty_when_there_is_one_question_or_none() {
        assert!(last_exchange(&tail(&[user("q"), ended(text_block("a"))])).earlier.is_empty());
        assert!(last_exchange("").earlier.is_empty());
    }

    #[test]
    fn earlier_keeps_the_latest_ten_and_each_message_to_the_character_cap() {
        let mut lines = Vec::new();
        for n in 0..8 {
            lines.push(user(&format!("q{n}")));
            lines.push(ended(text_block(&format!("a{n}"))));
        }
        lines.push(user("last"));
        let got = last_exchange(&tail(&lines)).earlier;
        assert_eq!(got.len(), CheckRules::N_MESSAGES_EARLIER);
        // 16건 중 마지막 10건이므로 q3부터다.
        assert_eq!(got[0], say(Speaker::User, "q3"));
        assert_eq!(got[9], say(Speaker::Assistant, "a7"));

        let long = "x".repeat(CheckRules::N_CHARS_EARLIER_MESSAGE + 50);
        let got = last_exchange(&tail(&[user(&long), ended(text_block("a")), user("last")])).earlier;
        assert_eq!(got[0].text.chars().count(), CheckRules::N_CHARS_EARLIER_MESSAGE + 1);
        assert!(got[0].text.ends_with('\u{2026}'));
    }

    #[test]
    fn earlier_drops_the_oldest_first_when_the_total_is_over_the_cap() {
        let big = "y".repeat(CheckRules::N_CHARS_EARLIER_MESSAGE - 1);
        let mut lines = Vec::new();
        for n in 0..5 {
            lines.push(user(&format!("{n}{big}")));
            lines.push(ended(text_block(&format!("{n}{big}"))));
        }
        lines.push(user("last"));
        let got = last_exchange(&tail(&lines)).earlier;
        let total: usize = got.iter().map(|message| message.text.chars().count()).sum();
        assert!(total <= CheckRules::N_CHARS_EARLIER_TOTAL, "{total}");
        // 10건 모두 2,000자라 8건(16,000자)만 남고, 남은 것은 가장 최근 8건이다.
        assert_eq!(got.len(), 8);
        assert!(got[0].text.starts_with('1'), "the two oldest were dropped");
        assert!(got[7].text.starts_with('4'));
    }
}
