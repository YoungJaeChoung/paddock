//! Antigravity(agy)가 대화마다 남기는 평문 기록(`transcript_full.jsonl`)에서 마지막 질문과 답을 뽑는다.
//!
//! 문서에 없는 형식이라 줄마다 JSON 한 개(`type`·`content`·`tool_calls`)라는 점만 쓰고, 모양이 다르면 빈 글이 된다.
//! 순수 해석만 한다: 파일을 찾고 읽는 쪽(앱)이 파일 끝부분의 글자를 넘겨 준다. 뽑은 글은 메모리에만 두고 로그에 남기지 않는다.
use super::agy_turns::agy_turns;
use super::transcript::Exchange;
use super::turns::exchange_of;
use crate::agent_resume::is_session_id;
use crate::agy_conversation::AgyFolders;

/// 기록 파일이 놓이는 폴더·파일 이름. 계정 폴더 아래 `antigravity-cli/brain/<대화 ID>/`에 있다.
pub struct AgyTranscript;

impl AgyTranscript {
    pub const BRAIN: &'static str = "brain";
    pub const LOGS: &'static str = ".system_generated/logs";
    pub const FILE: &'static str = "transcript_full.jsonl";
}

/// 기록 파일의 경로. 대화 ID의 모양이 아니면 None이다(경로에 넣기 전에 걸러 낸다).
///
/// `separator`는 그 경로를 읽는 환경의 경로 구분 글자다.
///
/// Examples
/// --------
/// | gemini_dir | 대화 ID | separator | 결과 |
/// |---|---|---|---|
/// | `/home/me/.gemini` | UUID | `/` | `/home/me/.gemini/antigravity-cli/brain/<ID>/.system_generated/logs/transcript_full.jsonl` |
/// | `C:\Users\me\.gemini` | UUID | `` | `C:\Users\me\.gemini\antigravity-cli\brain\<ID>\.system_generated\logs\transcript_full.jsonl` |
/// | 아무 폴더 | `../x` | `/` | None |
pub fn transcript_path(
    gemini_dir: &str,
    session_id: &str,
    separator: char,
) -> Option<String> {
    is_session_id(session_id).then(|| {
        let logs = AgyTranscript::LOGS.replace('/', &separator.to_string());
        let parts = [
            gemini_dir.trim_end_matches(['/', '\\']),
            AgyFolders::DATA,
            AgyTranscript::BRAIN,
            session_id,
            &logs,
            AgyTranscript::FILE,
        ];
        parts.join(&separator.to_string())
    })
}

/// 기록 끝부분에서 마지막 사람 글(질문)과, 그 뒤 마지막 AI 글이 도구 호출 없이 끝난(`status`가 `DONE`) 답이면 그 글을 뽑는다.
///
/// AI의 마지막 글이 도구를 부르는 줄이거나 `DONE`이 아니거나 아직 없으면(일하는 중이거나 멈춘 대화) 답은 빈 글이다.
/// 읽은 범위에 사람 글이 없으면(파일 끝만 읽어 질문이 밖에 있다) 질문과 답을 둘 다 비운다. 그 앞의 질문과 답(`earlier`)은 같은 읽기 한 번에서 같은 규칙(끝난 글만 답)으로 모은다.
/// 도구 결과·시스템 글·체크포인트·오류 줄과 JSON이 아닌 줄(파일 끝에서 잘린 첫 줄 포함)은 건너뛴다.
///
/// Examples
/// --------
/// | 줄들 | 결과 |
/// |---|---|
/// | USER_INPUT Q · PLANNER(tool_calls) · GENERIC · PLANNER(글) | Q / 글 |
/// | USER_INPUT Q · PLANNER(tool_calls) | Q / (빈 글) |
/// | USER_INPUT Q1 · PLANNER(글) · USER_INPUT Q2 | Q2 / (빈 글) |
/// | PLANNER(글, status가 DONE 아님) | (질문) / (빈 글) |
/// | PLANNER(글)만 (USER_INPUT 없음) | (빈 글) / (빈 글) |
/// | (빈 입력) | (빈 글) / (빈 글) |
pub fn last_exchange(jsonl_tail: &str) -> Exchange {
    exchange_of(&agy_turns(jsonl_tail))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::another_ai::rules::CheckRules;
    use crate::another_ai::transcript::{Message, Speaker};

    const ID: &str = "123e4567-e89b-42d3-a456-426614174000";

    fn user_input(text: &str) -> String {
        serde_json::json!({"step_index": 0, "source": "USER_EXPLICIT", "type": "USER_INPUT", "status": "DONE",
            "content": format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nnow\n</ADDITIONAL_METADATA>")})
        .to_string()
    }

    fn planner_text(text: &str) -> String {
        serde_json::json!({"type": "PLANNER_RESPONSE", "status": "DONE", "content": text}).to_string()
    }

    fn planner_tool() -> String {
        serde_json::json!({"type": "PLANNER_RESPONSE", "status": "DONE", "tool_calls": [{"name": "view_file"}]})
            .to_string()
    }

    fn generic() -> String {
        serde_json::json!({"type": "GENERIC", "content": "file body"}).to_string()
    }

    fn lines(items: &[String]) -> String {
        items.join("\n")
    }

    #[test]
    fn the_answer_is_the_last_planner_text_after_the_question() {
        let items = vec![user_input("why slow?"), planner_tool(), generic(), planner_text("It is the cache.")];
        assert_eq!(
            last_exchange(&lines(&items)),
            Exchange { question: "why slow?".into(), answer: "It is the cache.".into(), ..Default::default() }
        );
    }

    #[test]
    fn a_working_conversation_has_an_empty_answer() {
        let items = vec![user_input("q"), planner_text("first look"), planner_tool()];
        assert_eq!(
            last_exchange(&lines(&items)),
            Exchange { question: "q".into(), answer: String::new(), ..Default::default() }
        );
        let only_tool_result = vec![user_input("q"), planner_text("a"), generic()];
        assert_eq!(last_exchange(&lines(&only_tool_result)).answer, "a");
        // 글과 도구 호출이 함께 있는 줄은 중간 글이다.
        let both =
            serde_json::json!({"type": "PLANNER_RESPONSE", "content": "thinking aloud", "tool_calls": [{"name": "x"}]})
                .to_string();
        assert_eq!(last_exchange(&lines(&[user_input("q"), both])).answer, "");
    }

    #[test]
    fn the_last_question_wins_and_old_answers_do_not_follow_it() {
        let items = vec![user_input("q1"), planner_text("a1"), user_input("q2")];
        let got = last_exchange(&lines(&items));
        assert_eq!((got.question.as_str(), got.answer.as_str()), ("q2", ""));
        let items = vec![user_input("q1"), planner_text("a1"), user_input("q2"), planner_text("a2")];
        let got = last_exchange(&lines(&items));
        assert_eq!((got.question.as_str(), got.answer.as_str()), ("q2", "a2"));
        assert_eq!(got.earlier.len(), 2);
    }

    #[test]
    fn only_a_done_planner_line_is_an_answer() {
        let with_status = |status: Option<&str>| {
            let mut line = serde_json::json!({"type": "PLANNER_RESPONSE", "content": "a"});
            if let Some(status) = status {
                line["status"] = serde_json::json!(status);
            }
            line.to_string()
        };
        for (status, answer) in
            [(Some("DONE"), "a"), (Some("RUNNING"), ""), (Some("CANCELED"), ""), (Some("ERROR"), ""), (None, "")]
        {
            let got = last_exchange(&lines(&[user_input("q"), with_status(status)]));
            assert_eq!(got.answer, answer, "{status:?}");
            assert_eq!(got.question, "q");
        }
        // 끝난 글 뒤에 끝나지 않은 줄이 오면 일하는 중이다.
        let items = vec![user_input("q"), planner_text("done once"), with_status(Some("RUNNING"))];
        assert_eq!(last_exchange(&lines(&items)).answer, "");
    }

    #[test]
    fn without_a_user_input_in_the_range_both_are_empty() {
        let items = vec![generic(), planner_text("an answer to a question that was cut off")];
        assert_eq!(last_exchange(&lines(&items)), Exchange::default());
        assert_eq!(last_exchange(&lines(&[planner_text("a")])), Exchange::default());
    }

    #[test]
    fn a_question_without_the_wrapper_is_the_whole_content() {
        let bare = serde_json::json!({"type": "USER_INPUT", "content": "  plain question  "}).to_string();
        assert_eq!(last_exchange(&lines(&[bare])).question, "plain question");
    }

    #[test]
    fn other_kinds_and_broken_lines_are_skipped() {
        let system = serde_json::json!({"type": "SYSTEM_MESSAGE", "content": "x"}).to_string();
        let checkpoint = serde_json::json!({"type": "CHECKPOINT", "content": "x"}).to_string();
        let error = serde_json::json!({"type": "ERROR_MESSAGE", "content": "x"}).to_string();
        let items = vec![
            "ep_index\":3,\"cut".to_string(),
            user_input("q"),
            system,
            "not json".to_string(),
            checkpoint,
            planner_text("a"),
            error,
        ];
        assert_eq!(
            last_exchange(&lines(&items)),
            Exchange { question: "q".into(), answer: "a".into(), ..Default::default() }
        );
        assert_eq!(last_exchange(""), Exchange::default());
    }

    #[test]
    fn transcript_path_uses_the_given_separator_and_checks_the_id() {
        let unix = transcript_path("/home/me/.gemini", ID, '/').unwrap();
        assert_eq!(
            unix,
            format!("/home/me/.gemini/antigravity-cli/brain/{ID}/.system_generated/logs/transcript_full.jsonl")
        );
        let windows = transcript_path("C:\\Users\\me\\.gemini\\", ID, '\\').unwrap();
        assert_eq!(
            windows,
            format!(
                "C:\\Users\\me\\.gemini\\antigravity-cli\\brain\\{ID}\\.system_generated\\logs\\transcript_full.jsonl"
            )
        );
        for bad in ["../x", "", "123e4567", "123e4567-e89b-42d3-a456-42661417400/"] {
            assert_eq!(transcript_path("/home/me/.gemini", bad, '/'), None, "{bad}");
        }
    }

    #[test]
    fn earlier_has_the_questions_and_done_answers_before_the_last_exchange() {
        let items = vec![
            user_input("q1"),
            planner_tool(),
            generic(),
            planner_text("a1"),
            user_input("q2"),
            planner_tool(),
            user_input("q3"),
            planner_text("a3"),
        ];
        let got = last_exchange(&lines(&items));
        assert_eq!((got.question.as_str(), got.answer.as_str()), ("q3", "a3"));
        // q2는 답 없이 끝났으므로 질문만 남는다.
        assert_eq!(
            got.earlier,
            vec![
                Message { speaker: Speaker::User, text: "q1".into() },
                Message { speaker: Speaker::Assistant, text: "a1".into() },
                Message { speaker: Speaker::User, text: "q2".into() },
            ]
        );
        assert!(last_exchange(&lines(&[user_input("q"), planner_text("a")])).earlier.is_empty());
        assert!(last_exchange("").earlier.is_empty());
    }

    #[test]
    fn earlier_follows_the_same_caps_as_the_other_transcript() {
        let mut items = Vec::new();
        for n in 0..8 {
            items.push(user_input(&format!("q{n}")));
            items.push(planner_text(&format!("a{n}")));
        }
        items.push(user_input("last"));
        let got = last_exchange(&lines(&items)).earlier;
        assert_eq!(got.len(), CheckRules::N_MESSAGES_EARLIER);
        assert_eq!(got[0].text, "q3");
        assert_eq!(got[9].text, "a7");
    }
}
