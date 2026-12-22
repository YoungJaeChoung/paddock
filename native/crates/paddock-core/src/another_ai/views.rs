//! 차례 목록에서 보내는 글마다 필요한 부분을 자른다: 의견 묻기의 마지막 끝난 답, 일 넘기기의 최근 대화, 돌려보내기의 표지 뒤 답.
//!
//! 순수 해석만 한다. 뽑은 글은 메모리에만 두고 로그에 남기지 않는다.
use super::rules::{CheckRules, HandoverRules, ShareRules};
use super::transcript::{Message, earlier_within_caps, push_earlier, within_caps, within_caps_with_last};
use super::turns::{Turn, messages_of};

/// 의견을 물을 답: 마지막으로 끝난 차례의 사람 글과 답, 그 앞 대화.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Opinion {
    pub question: String,
    pub answer: String,
    /// 그 차례 앞의 말(사람 글과 끝난 AI 답), 오래된 것부터. `CheckRules`의 건수·글자 수 상한 안이다.
    pub earlier: Vec<Message>,
}

/// 돌려보낼 대상의 답: 표지가 든 글에 대한 첫 답과, 그 뒤 사용자가 더 물어 끝난 대화.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Review {
    pub first_answer: String,
    /// 더 물은 말(사람 글과 끝난 AI 답), 오래된 것부터. 상한을 넘으면 오래된 건부터 빠져 새 것이 남는다.
    pub follow_ups: Vec<Message>,
}

/// 보내는 글에 붙이는 표지 글. 대상 터미널의 기록에서 이 글이 든 사람 글을 찾는 열쇠다.
///
/// Examples
/// --------
/// | value        | 결과               |
/// |--------------|--------------------|
/// | `0x1a2b3c4d` | `paddock-1a2b3c4d` |
/// | `7`          | `paddock-00000007` |
pub fn marker_text(value: u32) -> String {
    format!("paddock-{value:08x}")
}

/// 마지막으로 끝난 차례를 의견을 물을 답으로 뽑는다. 끝난 차례가 없으면 None이다.
///
/// 마지막 차례에 사람 글이 있는데 끝난 답이 없으면(일하는 중이거나 끝나지 않고 멈춤) 앞 차례의 답을 올리지 않고 None이다.
/// 사람 글 없이 이어 쓴 답은 가장 가까운 앞의 사람 글을 질문으로 쓴다. 답은 자르지 않고(보내는 글이 자른다),
/// 앞 대화는 `earlier_within_caps`의 상한에 맞춘다.
///
/// Examples
/// --------
/// | 차례들                              | 결과                          |
/// |-------------------------------------|-------------------------------|
/// | [Q1 / A1, Q2 / A2]                  | Q2 / A2, 앞 대화 [Q1, A1]     |
/// | [Q1 / A1, (빈 글) / A2]             | Q1 / A2                       |
/// | [Q1 / A1, Q2 / (없음)]              | None                          |
/// | [Q / (없음)]                        | None                          |
pub fn opinion_of(turns: &[Turn]) -> Option<Opinion> {
    // 마지막 차례에 사람 글이 있는데 끝난 답이 없으면 앞 차례의 답은 마지막 답이 아니다.
    let is_last_unfinished = turns.last().is_some_and(|last| last.answer.is_none() && !last.human.trim().is_empty());
    let at = turns.iter().rposition(|turn| turn.answer.is_some()).filter(|_| !is_last_unfinished);
    at.map(|at| {
        let mut history: Vec<Message> = Vec::new();
        for turn in &turns[..at] {
            push_earlier(&mut history, &turn.human, turn.answer.as_deref().unwrap_or(""));
        }
        Opinion {
            // 사람 글 없이 이어 쓴 답은 가장 가까운 앞의 사람 글이 질문이다.
            question: turns[..=at]
                .iter()
                .rev()
                .map(|turn| turn.human.as_str())
                .find(|human| !human.trim().is_empty())
                .unwrap_or_default()
                .to_string(),
            answer: turns[at].answer.clone().unwrap_or_default(),
            earlier: earlier_within_caps(history),
        }
    })
}

/// 일 넘기기에 함께 넘길 최근 대화: 마지막 글부터 거꾸로 `HandoverRules::N_MESSAGES`건, 앞선 글은 `N_CHARS_MESSAGE`자,
/// 가장 최근 글은 `N_CHARS_LAST_MESSAGE`자까지, 합이 `N_CHARS_TOTAL`자를 넘으면 오래된 건부터 뺀다. 아직 답이 없는 마지막 사람 글도 든다.
pub fn handover_messages(turns: &[Turn]) -> Vec<Message> {
    within_caps_with_last(
        messages_of(turns),
        HandoverRules::N_MESSAGES,
        ShareRules::N_CHARS_MESSAGE,
        HandoverRules::N_CHARS_LAST_MESSAGE,
        HandoverRules::N_CHARS_TOTAL,
    )
}

/// 표지가 든 마지막 사람 글의 차례와, 그 뒤 끝난 차례들. 표지가 없으면 None이다.
///
/// 표지 글의 차례에 답이 아직 없으면 뒤 차례를 첫 답으로 오해하지 않도록 빈 목록이다.
/// 끝나지 않은 뒤 차례는 뺀다. 목록의 첫 차례가 표지 글과 그 첫 답이다.
///
/// Examples
/// --------
/// | 차례들                                               | 결과                       |
/// |------------------------------------------------------|----------------------------|
/// | [표지 글 / 답, 더 물음 / 답, 더 물음 / (없음)]        | 앞 둘                      |
/// | [표지 글 / (없음), 다른 글 / 답]                      | (빈 목록)                  |
/// | [다른 글 / 답]                                       | None                       |
pub fn turns_after_marker(
    turns: &[Turn],
    marker: &str,
) -> Option<Vec<Turn>> {
    turns.iter().rposition(|turn| turn.human.contains(marker)).map(|at| {
        if turns[at].answer.is_some() {
            turns[at..].iter().filter(|turn| turn.answer.is_some()).cloned().collect()
        } else {
            Vec::new()
        }
    })
}

/// 표지 뒤의 첫 답과 더 물은 대화를 돌려보낼 글의 재료로 뽑는다. 표지가 없거나 아직 첫 답이 없으면 None이다.
///
/// 더 물은 대화는 `CheckRules::N_CHARS_FOLLOW_UP_TOTAL`자까지이고 넘으면 오래된 건부터 뺀다(새 것이 남는다).
/// 첫 답은 자르지 않는다(보내는 글이 자른다).
pub fn review_after_marker(
    turns: &[Turn],
    marker: &str,
) -> Option<Review> {
    let after = turns_after_marker(turns, marker).unwrap_or_default();
    after.split_first().map(|(first, rest)| Review {
        first_answer: first.answer.clone().unwrap_or_default(),
        follow_ups: within_caps(
            messages_of(rest),
            usize::MAX,
            CheckRules::N_CHARS_EARLIER_MESSAGE,
            CheckRules::N_CHARS_FOLLOW_UP_TOTAL,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::another_ai::agy_turns::agy_turns;
    use crate::another_ai::transcript::Speaker;

    fn turn(
        human: &str,
        answer: Option<&str>,
    ) -> Turn {
        Turn { human: human.into(), answer: answer.map(str::to_string) }
    }

    fn say(
        speaker: Speaker,
        text: &str,
    ) -> Message {
        Message { speaker, text: text.into() }
    }

    const MARKER: &str = "paddock-1a2b3c4d";

    fn asked(question: &str) -> String {
        format!("{question}\n\n(Paddock ref {MARKER}. Leave this line as it is.)")
    }

    #[test]
    fn the_marker_is_paddock_and_eight_hex_digits() {
        assert_eq!(marker_text(0x1a2b3c4d), "paddock-1a2b3c4d");
        assert_eq!(marker_text(7), "paddock-00000007");
    }

    #[test]
    fn the_opinion_is_the_last_finished_turn_with_the_ones_before_it() {
        let turns = vec![turn("q1", Some("a1")), turn("q2", Some("a2"))];
        let got = opinion_of(&turns).unwrap();
        assert_eq!((got.question.as_str(), got.answer.as_str()), ("q2", "a2"));
        assert_eq!(got.earlier, vec![say(Speaker::User, "q1"), say(Speaker::Assistant, "a1")]);
        assert_eq!(opinion_of(&[turn("q", None)]), None);
        assert_eq!(opinion_of(&[]), None);
    }

    #[test]
    fn an_unfinished_last_turn_with_a_human_line_gives_no_opinion() {
        let turns = vec![turn("q1", Some("a1")), turn("q2", None)];
        assert_eq!(opinion_of(&turns), None, "the earlier answer is not the last answer");
        // 사람 글 없이 답만 이어진 차례는 끝난 답이라 그대로 쓴다.
        assert!(opinion_of(&[turn("q1", Some("a1")), turn("", Some("a2"))]).is_some());
    }

    #[test]
    fn an_answer_without_a_human_line_takes_the_nearest_earlier_human_line_as_its_question() {
        let turns = vec![turn("q1", Some("a1")), turn("", Some("a2"))];
        let got = opinion_of(&turns).unwrap();
        assert_eq!((got.question.as_str(), got.answer.as_str()), ("q1", "a2"));
        assert_eq!(got.earlier, vec![say(Speaker::User, "q1"), say(Speaker::Assistant, "a1")]);
        let alone = opinion_of(&[turn("", Some("a"))]).unwrap();
        assert_eq!(alone.question, "");
    }

    #[test]
    fn the_handover_keeps_the_latest_thirty_messages_within_the_caps() {
        let turns: Vec<Turn> = (0..20).map(|n| turn(&format!("q{n}"), Some(&format!("a{n}")))).collect();
        let got = handover_messages(&turns);
        assert_eq!(got.len(), HandoverRules::N_MESSAGES);
        assert_eq!(got[0].text, "q5");
        assert_eq!(got[29].text, "a19");
        // 앞선 글은 2,000자, 마지막 글은 8,000자까지, 합이 40,000자를 넘으면 오래된 건부터 빠진다.
        let big = "z".repeat(ShareRules::N_CHARS_MESSAGE + 10);
        let long_last = "w".repeat(HandoverRules::N_CHARS_LAST_MESSAGE + 20);
        let mut turns: Vec<Turn> = (0..14).map(|n| turn(&format!("{n}{big}"), Some(&big))).collect();
        turns.push(turn("last q", Some(&long_last)));
        let got = handover_messages(&turns);
        let total: usize = got.iter().map(|message| message.text.chars().count()).sum();
        assert!(total <= HandoverRules::N_CHARS_TOTAL, "{total}");
        let (last, earlier) = got.split_last().unwrap();
        assert!(earlier.iter().all(|message| message.text.chars().count() <= ShareRules::N_CHARS_MESSAGE + 1));
        assert_eq!(
            last.text.chars().count(),
            HandoverRules::N_CHARS_LAST_MESSAGE + 1,
            "last message keeps up to 8,000"
        );
        assert!(last.text.starts_with('w'), "the newest message stays");
        // 마지막 차례의 아직 답 없는 사람 글도 대화에 든다.
        assert_eq!(handover_messages(&[turn("q", None)]), vec![say(Speaker::User, "q")]);
    }

    #[test]
    fn after_the_marker_the_first_answer_and_the_finished_follow_ups_come_back() {
        let turns = vec![
            turn("older", Some("old answer")),
            turn(&asked("is it right?"), Some("first review")),
            turn("and b?", Some("b is fine")),
            turn("and c?", None),
        ];
        let got = review_after_marker(&turns, MARKER).unwrap();
        assert_eq!(got.first_answer, "first review");
        assert_eq!(got.follow_ups, vec![say(Speaker::User, "and b?"), say(Speaker::Assistant, "b is fine")]);
        let kept = turns_after_marker(&turns, MARKER).unwrap();
        assert_eq!(kept.len(), 2, "the unfinished last turn is left out");
    }

    #[test]
    fn without_the_marker_nothing_is_found_and_without_an_answer_the_list_is_empty() {
        let turns = vec![turn("older", Some("old answer"))];
        assert_eq!(turns_after_marker(&turns, MARKER), None);
        assert_eq!(review_after_marker(&turns, MARKER), None);
        let waiting = vec![turn(&asked("q"), None), turn("later", Some("later answer"))];
        assert_eq!(turns_after_marker(&waiting, MARKER), Some(vec![]));
        assert_eq!(review_after_marker(&waiting, MARKER), None);
    }

    #[test]
    fn follow_ups_keep_the_newest_when_over_the_cap() {
        let big = "y".repeat(CheckRules::N_CHARS_EARLIER_MESSAGE);
        let mut turns = vec![turn(&asked("q"), Some("first"))];
        turns.extend((0..6).map(|n| turn(&format!("{n}{}", &big[1..]), Some(&big))));
        let got = review_after_marker(&turns, MARKER).unwrap();
        let total: usize = got.follow_ups.iter().map(|message| message.text.chars().count()).sum();
        assert!(total <= CheckRules::N_CHARS_FOLLOW_UP_TOTAL, "{total}");
        assert_eq!(got.follow_ups.len(), 8);
        assert!(got.follow_ups[7].text.starts_with('y'));
        assert!(got.follow_ups[6].text.starts_with('5'));
    }

    #[test]
    fn the_marker_is_found_in_an_agy_wrapped_human_line() {
        let wrapped = format!(
            "<USER_REQUEST>\n{}\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nnow\n</ADDITIONAL_METADATA>",
            asked("q")
        );
        let lines = [
            serde_json::json!({"type": "USER_INPUT", "content": wrapped}).to_string(),
            serde_json::json!({"type": "PLANNER_RESPONSE", "status": "DONE", "content": "the review"}).to_string(),
        ]
        .join("\n");
        let got = review_after_marker(&agy_turns(&lines), MARKER).unwrap();
        assert_eq!(got.first_answer, "the review");
        assert!(got.follow_ups.is_empty());
    }

    #[test]
    fn a_command_line_after_the_marked_answer_keeps_the_review_and_the_last_answer() {
        let ended = serde_json::json!({"type": "assistant", "message": {"role": "assistant", "stop_reason": "end_turn",
            "content": [{"type": "text", "text": "REVIEW"}]}})
        .to_string();
        let lines = [
            serde_json::json!({"type": "user", "message": {"role": "user", "content": asked("check")}}).to_string(),
            ended,
            serde_json::json!({"type": "user", "message": {"role": "user", "content": "<command-name>/cost</command-name>"}})
                .to_string(),
        ]
        .join("\n");
        let turns = crate::another_ai::turns::claude_turns(&lines);
        assert_eq!(turns_after_marker(&turns, MARKER).map(|kept| kept.len()), Some(1));
        assert_eq!(opinion_of(&turns).map(|opinion| opinion.answer), Some("REVIEW".to_string()));
    }
}
