//! Codex의 세션 기록(`rollout-*.jsonl`)을 차례 목록으로 읽는다. 모양은 Claude·agy 기록용 `turns`와 같다.
//!
//! 순수 해석만 한다: 파일을 찾고 읽는 쪽(앱)이 파일 끝부분의 글자를 넘겨 준다. 뽑은 글은 메모리에만 두고 로그에 남기지 않는다.
use serde_json::Value;

use super::turns::Turn;

/// `response_item` 폴백에서 Codex가 자동으로 끼워 넣는 사용자 문맥 머리말. 사람이 친 말이 아니다.
const CODEX_INJECTED_PREFIXES: [&str; 6] = [
    "<environment_context>",
    "<user_instructions>",
    "<INSTRUCTIONS>",
    "<permissions instructions>",
    "# AGENTS.md",
    "<collaboration_mode>",
];

/// 도구 호출을 뜻하는 `response_item` payload 종류. 이 줄이 나오면 그 앞의 중간 안내 글은 최종 답이 아니다.
fn is_tool_call(payload_type: Option<&str>) -> bool {
    matches!(payload_type, Some("function_call" | "custom_tool_call" | "local_shell_call" | "web_search_call"))
}

/// `event_msg` payload에서 글자를 꺼낸다. Codex 판에 따라 `message`·`text`·`content` 칸을 쓴다.
fn event_text(payload: &Value) -> Option<String> {
    ["message", "text", "content"]
        .into_iter()
        .find_map(|key| payload.get(key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// `response_item` message payload에서 글자 조각을 모아 하나의 글로 잇는다.
fn response_message_text(
    payload: &Value,
    part_type: &str,
) -> Option<String> {
    let content = payload.get("content")?;
    let joined = match content {
        Value::String(text) => text.trim().to_string(),
        Value::Array(parts) => parts
            .iter()
            .filter(|part| {
                let kind = part.get("type").and_then(Value::as_str);
                kind == Some(part_type) || kind == Some("text")
            })
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => return None,
    };
    (!joined.is_empty()).then_some(joined)
}

/// 열려 있던 차례를 닫는다. 사람 글이 있을 때만 차례로 남긴다.
fn close_turn(
    turns: &mut Vec<Turn>,
    human: Option<String>,
    last_answer: Option<String>,
) {
    if let Some(human) = human {
        let answer = last_answer.filter(|text| !text.is_empty());
        turns.push(Turn { human, answer });
    }
}

/// 줄 목록에 `event_msg` 대화 사건(`user_message`·`agent_message`·`task_complete`·`turn_complete`)이 하나라도 있는가.
fn has_event_dialogue(lines: &[Value]) -> bool {
    lines.iter().any(|line| {
        line.get("type").and_then(Value::as_str) == Some("event_msg")
            && matches!(
                line.get("payload").and_then(|p| p.get("type")).and_then(Value::as_str),
                Some("user_message" | "agent_message" | "task_complete" | "turn_complete")
            )
    })
}

/// `event_msg` 기준으로 차례 목록을 뽑는다. `response_item` 도구 호출이 오면 그 앞의 안내 글은 지운다.
fn parse_from_events(lines: &[Value]) -> Vec<Turn> {
    let mut turns: Vec<Turn> = Vec::new();
    let mut human: Option<String> = None;
    let mut last_answer: Option<String> = None;
    for line in lines {
        let line_type = line.get("type").and_then(Value::as_str);
        let Some(payload) = line.get("payload") else { continue };
        let payload_type = payload.get("type").and_then(Value::as_str);
        match (line_type, payload_type) {
            (Some("event_msg"), Some("user_message")) => {
                if let Some(text) = event_text(payload) {
                    close_turn(&mut turns, human.take(), last_answer.take());
                    human = Some(text);
                }
            }
            (Some("event_msg"), Some("agent_message")) => {
                if let Some(text) = event_text(payload) {
                    last_answer = Some(text);
                }
            }
            (Some("event_msg"), Some("task_complete" | "turn_complete")) => {
                if let Some(text) = payload
                    .get("last_agent_message")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                {
                    last_answer = Some(text.to_string());
                }
            }
            (Some("event_msg"), Some("turn_aborted")) => {
                last_answer = None;
            }
            (Some("response_item"), kind) if is_tool_call(kind) => {
                last_answer = None;
            }
            _ => {}
        }
    }
    close_turn(&mut turns, human, last_answer);
    turns
}

/// `event_msg` 대화 사건이 없는 기록을 위한 `response_item` 폴백 해석. 시스템이 끼워 넣은 사용자 문맥은 거른다.
fn parse_from_response_items(lines: &[Value]) -> Vec<Turn> {
    let mut turns: Vec<Turn> = Vec::new();
    let mut human: Option<String> = None;
    let mut last_answer: Option<String> = None;
    for line in lines {
        if line.get("type").and_then(Value::as_str) != Some("response_item") {
            continue;
        }
        let Some(payload) = line.get("payload") else { continue };
        let payload_type = payload.get("type").and_then(Value::as_str);
        if is_tool_call(payload_type) {
            last_answer = None;
            continue;
        }
        if payload_type != Some("message") {
            continue;
        }
        match payload.get("role").and_then(Value::as_str) {
            Some("user") => {
                if let Some(text) = response_message_text(payload, "input_text")
                    && !CODEX_INJECTED_PREFIXES.iter().any(|prefix| text.starts_with(prefix))
                {
                    close_turn(&mut turns, human.take(), last_answer.take());
                    human = Some(text);
                }
            }
            Some("assistant") => {
                if let Some(text) = response_message_text(payload, "output_text") {
                    last_answer = Some(text);
                }
            }
            _ => {}
        }
    }
    close_turn(&mut turns, human, last_answer);
    turns
}

/// Codex rollout 기록 끝부분을 차례 목록으로 읽는다. 오래된 차례부터다.
///
/// `event_msg` 대화 사건(`user_message`·`agent_message`·`task_complete`)이 있으면 그것을 쓰고(시스템 지시문과 섞이지 않는다),
/// 없을 때만 `response_item` 메시지로 내려간다. 도구 호출 앞의 중간 안내 글과 중단된 차례(`turn_aborted`), 깨진 줄(파일 끝에서 잘린
/// 첫 줄 포함)은 건너뛴다. 사람 글이 읽은 범위에 없으면 빈 목록이다.
///
/// Examples
/// --------
/// | 줄들 | 결과 |
/// |---|---|
/// | user_message Q · agent_message(안내) · function_call · agent_message A · task_complete | [Q / A] |
/// | user_message Q · agent_message(안내) · function_call | [Q / (없음)] |
/// | user_message Q · agent_message A · turn_aborted | [Q / (없음)] |
/// | agent_message만 (user_message 없음) | (빈 목록) |
pub fn codex_turns(jsonl_tail: &str) -> Vec<Turn> {
    let lines: Vec<Value> = jsonl_tail.lines().filter_map(|raw| serde_json::from_str::<Value>(raw).ok()).collect();
    if has_event_dialogue(&lines) { parse_from_events(&lines) } else { parse_from_response_items(&lines) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(payload: Value) -> String {
        serde_json::json!({"timestamp": "2026-12-22T00:00:00Z", "type": "event_msg", "payload": payload}).to_string()
    }

    fn response(payload: Value) -> String {
        serde_json::json!({"timestamp": "2026-12-22T00:00:00Z", "type": "response_item", "payload": payload})
            .to_string()
    }

    fn turn(
        human: &str,
        answer: Option<&str>,
    ) -> Turn {
        Turn { human: human.into(), answer: answer.map(str::to_string) }
    }

    #[test]
    fn event_turns_drop_commentary_before_tool_calls_and_keep_final_answers() {
        let lines = [
            "truncated-first-line{",
            &event(serde_json::json!({"type": "user_message", "message": "fix the bug"})),
            &event(serde_json::json!({"type": "agent_message", "message": "Let me inspect the file."})),
            &response(serde_json::json!({"type": "function_call", "name": "shell"})),
            &event(serde_json::json!({"type": "agent_message", "message": "Fixed in main.rs."})),
            &event(serde_json::json!({"type": "task_complete", "last_agent_message": "Fixed in main.rs."})),
            &event(serde_json::json!({"type": "user_message", "message": "check tests"})),
            &event(serde_json::json!({"type": "agent_message", "message": "Running cargo test"})),
            &response(serde_json::json!({"type": "custom_tool_call", "name": "apply_patch"})),
        ]
        .join("\n");
        assert_eq!(
            codex_turns(&lines),
            vec![turn("fix the bug", Some("Fixed in main.rs.")), turn("check tests", None)]
        );
    }

    #[test]
    fn task_complete_last_agent_message_fills_answer_and_turn_aborted_clears_it() {
        let lines = [
            event(serde_json::json!({"type": "user_message", "message": "q1"})),
            event(serde_json::json!({"type": "task_complete", "last_agent_message": "a1"})),
            event(serde_json::json!({"type": "user_message", "message": "q2"})),
            event(serde_json::json!({"type": "agent_message", "message": "partial"})),
            event(serde_json::json!({"type": "turn_aborted"})),
        ]
        .join("\n");
        assert_eq!(codex_turns(&lines), vec![turn("q1", Some("a1")), turn("q2", None)]);
    }

    #[test]
    fn response_item_fallback_skips_injected_context_and_tool_commentary() {
        let lines = [
            response(serde_json::json!({
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "<environment_context>\ncwd=/repo\n</environment_context>"}]
            })),
            response(serde_json::json!({
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "why is it slow?"}]
            })),
            response(serde_json::json!({
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "Checking..."}]
            })),
            response(serde_json::json!({"type": "local_shell_call", "command": ["ls"]})),
            response(serde_json::json!({
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "Because of O(n^2) loop."}]
            })),
        ]
        .join("\n");
        assert_eq!(codex_turns(&lines), vec![turn("why is it slow?", Some("Because of O(n^2) loop."))]);
    }

    #[test]
    fn without_a_human_line_the_list_is_empty() {
        let only_agent = event(serde_json::json!({"type": "agent_message", "message": "orphan"}));
        assert!(codex_turns(&only_agent).is_empty());
        assert!(codex_turns("").is_empty());
    }
}
