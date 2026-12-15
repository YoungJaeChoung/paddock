//! 의견을 물은 뒤 답을 돌려받는 연결: 대상 터미널마다 하나, 원래 터미널과 질문한 표지·원래 답을 쥔다.
//!
//! 화면과 파일을 모른다. 글은 메모리에만 두고 디스크·로그에 쓰지 않는다. 앱을 다시 시작하면 사라진다.
use std::collections::HashMap;

use paddock_core::another_ai::prompt::return_prompt;
use paddock_core::another_ai::rules::CheckRules;
use paddock_core::another_ai::turns::Turn;
use paddock_core::another_ai::views::{review_after_marker, turns_after_marker};

use super::dialog_model::LinkSeed;

/// 대상 터미널 하나에 걸린 연결.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// 답을 돌려받을 원래 터미널.
    pub origin: u32,
    /// 원래 터미널에서 도는 도구(`claude`·`codex`·`agy`). 돌려보낼 글을 받을 도구이고 `Send answer to …` 단추 글에 쓴다.
    pub origin_provider: String,
    /// 대상 터미널에서 도는 도구. 대상의 대화 기록을 읽을 수 있는 도구인지 가른다.
    pub target_provider: String,
    pub seed: LinkSeed,
    /// 대상 터미널 기록에서 표지 뒤에 끝난 차례의 수. 0이면 아직 돌려보낼 답이 없다.
    pub n_turns_ready: usize,
    /// 마지막으로 기록을 읽은 대상 터미널의 상태 번호. 상태가 바뀔 때만 다시 읽으려고 쥔다.
    read_version: Option<u32>,
    is_reading: bool,
    /// 대상 도구의 대화 기록 파일을 찾을 수 없다고 확인했다. 그때는 터미널에서 고른 글만 돌려보낼 수 있다.
    pub is_unreadable: bool,
}

impl Link {
    pub fn new(
        origin: u32,
        origin_provider: String,
        target_provider: String,
        seed: LinkSeed,
    ) -> Self {
        Self {
            origin,
            origin_provider,
            target_provider,
            seed,
            n_turns_ready: 0,
            read_version: None,
            is_reading: false,
            is_unreadable: false,
        }
    }

    /// 대상의 기록을 지금 다시 읽어야 하는가: 쉬는 중이고, 읽는 중이 아니고, 마지막으로 읽은 뒤 상태가 바뀌었다.
    pub fn wants_read(
        &self,
        version: u32,
        is_resting: bool,
    ) -> bool {
        is_resting && !self.is_reading && self.read_version != Some(version)
    }

    pub fn begin_read(
        &mut self,
        version: u32,
    ) {
        self.is_reading = true;
        self.read_version = Some(version);
    }

    /// 기록을 읽은 결과를 받는다. `None`이면 기록을 읽지 못한 것이라 돌려보낼 답 수를 그대로 둔다.
    pub fn finish_read(
        &mut self,
        n_turns_ready: Option<usize>,
    ) {
        self.is_reading = false;
        if let Some(n_turns_ready) = n_turns_ready {
            self.n_turns_ready = n_turns_ready;
        }
    }
}

/// 대상 터미널 번호별 연결. 터미널 하나에 연결 하나이고 새 연결이 옛 연결을 바꾼다.
#[derive(Debug, Default)]
pub struct Links {
    by_target: HashMap<u32, Link>,
}

impl Links {
    pub fn link(
        &mut self,
        target: u32,
        link: Link,
    ) {
        self.by_target.insert(target, link);
    }

    pub fn get(
        &self,
        target: u32,
    ) -> Option<&Link> {
        self.by_target.get(&target)
    }

    pub fn get_mut(
        &mut self,
        target: u32,
    ) -> Option<&mut Link> {
        self.by_target.get_mut(&target)
    }

    /// 연결을 끝낸다(답을 돌려보냈을 때).
    pub fn take(
        &mut self,
        target: u32,
    ) -> Option<Link> {
        self.by_target.remove(&target)
    }

    /// 연결된 대상 터미널 번호들.
    pub fn ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.by_target.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    /// 같은 대화를 이어 열어 터미널 번호가 `old`에서 `new`로 바뀌었을 때, 그 터미널이 대상이거나 원래 터미널인 연결을 새 번호로 옮긴다.
    pub fn move_terminal(
        &mut self,
        old: u32,
        new: u32,
    ) {
        if let Some(link) = self.by_target.remove(&old) {
            self.by_target.insert(new, link);
        }
        for link in self.by_target.values_mut() {
            if link.origin == old {
                link.origin = new;
            }
        }
    }

    /// 터미널이 탭에서 빠졌을 때 그 터미널이 대상이거나 원래 터미널인 연결을 모두 지운다. 지운 연결이 있었으면 true다.
    pub fn forget_terminal(
        &mut self,
        id: u32,
    ) -> bool {
        let before = self.by_target.len();
        self.by_target.retain(|target, link| *target != id && link.origin != id);
        self.by_target.len() != before
    }
}

/// 대상 도구의 대화 기록을 읽을 수 없다고 확인했는가.
///
/// 기록 파일을 못 찾았어도 `claude`·`agy`는 읽을 수 있는 도구다: 막 연 터미널은 기록 파일이 아직 없을 뿐이다.
/// 기록을 읽는 길이 없는 도구(그 밖의 모든 도구)가 파일을 못 찾았을 때만 참이다.
///
/// Examples
/// --------
/// | 대상 도구 | 기록 파일을 찾음 | 결과 |
/// |-----------|------------------|------|
/// | `claude`  | 아니오 (막 연 터미널) | 거짓 |
/// | `agy`     | 아니오           | 거짓 |
/// | `codex`   | 아니오           | 참   |
/// | `codex`   | 예               | 거짓 |
pub fn is_unreadable_tool(
    target_provider: &str,
    is_source_found: bool,
) -> bool {
    !is_source_found && !matches!(target_provider, "claude" | "agy")
}

/// 대상 기록에서 표지 뒤에 끝난 차례의 수. 표지를 못 찾았으면 0이다.
pub fn n_turns_ready(
    turns: &[Turn],
    marker: &str,
) -> usize {
    turns_after_marker(turns, marker).map_or(0, |after| after.len())
}

/// 돌려보낼 글의 답 길이 안내(단어 수). 질문을 고쳐 썼으면 자유 질문의 값이다.
fn n_words_of(link: &Link) -> usize {
    if link.seed.question.is_some() { CheckRules::N_WORDS_QUESTION } else { CheckRules::N_WORDS_CRITIQUE }
}

/// 대상 기록에서 돌려보낼 글을 만든다. 표지를 못 찾았거나 첫 답이 아직 없으면 None이다.
///
/// 표지가 든 글에 대한 첫 답이 `<review>`가 되고, 그 뒤 사용자가 더 물어 끝난 차례들이 `<follow_up>`가 된다.
pub fn return_text(
    link: &Link,
    turns: &[Turn],
) -> Option<String> {
    review_after_marker(turns, &link.seed.marker).map(|review| {
        return_prompt(
            &link.seed.target_tool,
            link.seed.question.as_deref(),
            &link.seed.answer,
            &review.first_answer,
            &review.follow_ups,
            n_words_of(link),
        )
    })
}

/// 기록을 못 읽을 때 터미널에서 고른 글을 대상의 답으로 삼아 돌려보낼 글을 만든다. 더 물은 대화는 없다.
pub fn selection_return_text(
    link: &Link,
    selection: &str,
) -> String {
    return_prompt(
        &link.seed.target_tool,
        link.seed.question.as_deref(),
        &link.seed.answer,
        selection.trim(),
        &[],
        n_words_of(link),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed(question: Option<&str>) -> LinkSeed {
        LinkSeed {
            marker: "paddock-0000abcd".to_string(),
            question: question.map(str::to_string),
            answer: "ORIGINAL-ANSWER".to_string(),
            target_tool: "Antigravity".to_string(),
        }
    }

    fn link(origin: u32) -> Link {
        Link::new(origin, "claude".to_string(), "agy".to_string(), seed(None))
    }

    fn turn(
        human: &str,
        answer: Option<&str>,
    ) -> Turn {
        Turn { human: human.to_string(), answer: answer.map(str::to_string) }
    }

    /// 터미널 번호가 바뀌면 그 터미널이 대상인 연결과 원래 터미널인 연결이 새 번호를 따른다.
    #[test]
    fn test_a_moved_terminal_keeps_the_links_it_is_part_of() {
        let mut links = Links::default();
        links.link(5, link(1));
        links.link(7, link(5));
        links.move_terminal(5, 9);
        assert_eq!(links.ids(), vec![7, 9]);
        assert_eq!(links.get(9).map(|link| link.origin), Some(1));
        assert_eq!(links.get(7).map(|link| link.origin), Some(9));
        links.move_terminal(1, 2);
        assert_eq!(links.get(9).map(|link| link.origin), Some(2));
    }

    #[test]
    fn test_a_missing_record_is_unreadable_only_for_tools_without_a_record() {
        assert!(!is_unreadable_tool("claude", false), "a terminal just opened has no record file yet");
        assert!(!is_unreadable_tool("agy", false));
        assert!(is_unreadable_tool("codex", false));
        assert!(!is_unreadable_tool("codex", true));
        assert!(!is_unreadable_tool("claude", true));
        assert!(is_unreadable_tool("", false), "an unknown tool has no record to read");
    }

    /// T28: 대상 터미널 하나에 연결 하나이고, 새 연결이 옛 연결을 바꾼다.
    #[test]
    fn test_a_target_holds_one_link_and_the_newer_one_replaces_it() {
        let mut links = Links::default();
        links.link(5, link(1));
        links.link(7, link(1));
        links.link(5, link(2));
        assert_eq!(links.ids(), vec![5, 7]);
        assert_eq!(links.get(5).map(|link| link.origin), Some(2));
    }

    /// T29: 터미널이 닫히면 그 터미널이 대상이거나 원래 터미널인 연결이 사라진다.
    #[test]
    fn test_a_closed_terminal_drops_the_links_it_is_part_of() {
        let mut links = Links::default();
        links.link(5, link(1));
        links.link(7, link(2));
        links.link(9, link(2));
        assert!(links.forget_terminal(5), "5 was a target");
        assert_eq!(links.ids(), vec![7, 9]);
        assert!(links.forget_terminal(2), "2 was the origin of both");
        assert!(links.ids().is_empty());
        assert!(!links.forget_terminal(2), "nothing left to forget");
    }

    /// T30: 답을 돌려보내 연결을 끝내면 그 연결은 사라지고, 읽기는 상태가 바뀔 때만 다시 한다.
    #[test]
    fn test_sending_the_answer_back_ends_the_link_and_a_read_runs_once_per_state() {
        let mut links = Links::default();
        links.link(5, link(1));
        let target = links.get_mut(5).unwrap();
        assert!(target.wants_read(1, true));
        assert!(!target.wants_read(1, false), "a working terminal is not read");
        target.begin_read(1);
        assert!(!target.wants_read(2, true), "one read at a time");
        target.finish_read(Some(2));
        assert_eq!(target.n_turns_ready, 2);
        assert!(!target.wants_read(1, true), "the same state is not read twice");
        assert!(target.wants_read(2, true));
        target.begin_read(2);
        target.finish_read(None);
        assert_eq!(target.n_turns_ready, 2, "an unreadable record keeps the count");
        assert!(links.take(5).is_some());
        assert!(links.get(5).is_none() && links.take(5).is_none());
    }

    #[test]
    fn test_the_return_text_carries_the_first_reply_and_what_the_user_asked_next() {
        let turns = [
            turn("older question", Some("older reply")),
            turn(
                "Another AI (Claude) gave ... (Paddock ref paddock-0000abcd. Leave this line as it is.)",
                Some("FIRST-REVIEW"),
            ),
            turn("which one first?", Some("SECOND-REPLY")),
            turn("still thinking", None),
        ];
        assert_eq!(n_turns_ready(&turns, "paddock-0000abcd"), 2);
        assert_eq!(n_turns_ready(&turns, "paddock-ffff0000"), 0);
        let text = return_text(&link(1), &turns).unwrap();
        assert!(text.starts_with("Another AI (Antigravity) reviewed the answer below."), "{text}");
        assert!(text.contains("ORIGINAL-ANSWER") && text.contains("FIRST-REVIEW"), "{text}");
        assert!(text.contains("<follow_up>") && text.contains("[User] which one first?"), "{text}");
        assert!(text.contains("[Antigravity] SECOND-REPLY") && !text.contains("still thinking"), "{text}");
        assert!(text.contains("under 400 words"), "{text}");
        // 질문을 고쳐 쓴 연결은 그 질문에 답한 글을 따지는 틀과 자유 질문의 길이를 쓴다.
        let edited = Link::new(1, "claude".to_string(), "agy".to_string(), seed(Some("Is there a simpler way?")));
        let text = return_text(&edited, &turns[..2]).unwrap();
        assert!(text.contains("<question>\nIs there a simpler way?") && !text.contains("<follow_up>"), "{text}");
        // 표지가 없거나 첫 답이 아직 없으면 글이 없다.
        assert_eq!(return_text(&link(1), &turns[..1]), None);
        assert_eq!(return_text(&link(1), &[turn("marker paddock-0000abcd", None)]), None);
    }

    #[test]
    fn test_a_selection_stands_in_for_the_reply_without_follow_ups() {
        let text = selection_return_text(&link(1), "  picked review \n");
        assert!(text.contains("<review>\npicked review\n</review>"), "{text}");
        assert!(text.contains("ORIGINAL-ANSWER") && !text.contains("<follow_up>"), "{text}");
    }
}
