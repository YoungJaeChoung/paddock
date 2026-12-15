//! 다른 터미널로 보낼 글을 붙일 때까지 들고 있는 상태와 그 상태 줄 글.
//!
//! 글은 메모리에만 두고 디스크·로그에 쓰지 않는다. 앱을 다시 시작하면 사라진다.
//! 붙일 때를 정하는 판정은 `paddock_core::another_ai::placement`이고, 이 모듈은 터미널마다 들고 있는 글과 사용자에게 보일 글만 맡는다.
use std::collections::HashMap;

use paddock_core::agent_model::StatusState;
use paddock_core::another_ai::placement::{AgentNow, Hold};
use paddock_protocol::message::TerminalState;

/// 들고 있는 글의 종류. 단추 이름과 상태 줄 글이 이 값에서 갈린다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldKind {
    /// 다른 AI에게 의견을 묻는 글.
    Question,
    /// 다른 AI에게 일을 넘기는 글.
    Handover,
    /// 의견을 받은 답을 원래 터미널로 돌려보내는 글.
    Answer,
}

impl HeldKind {
    /// 글의 이름: `question`·`handover`·`answer`.
    pub fn noun(self) -> &'static str {
        match self {
            Self::Question => "question",
            Self::Handover => "handover",
            Self::Answer => "answer",
        }
    }

    /// 탭 줄 단추 글: `Paste question`·`Paste handover`·`Paste answer`.
    pub fn paste_label(self) -> String {
        format!("Paste {}", self.noun())
    }
}

/// 터미널 하나에 붙이려고 들고 있는 글.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub text: String,
    pub kind: HeldKind,
    /// 글이 나온 터미널의 이름. 돌려보내는 글의 상태 줄이 쓴다.
    pub from_title: String,
    /// 받을 도구(`claude`·`codex`·`agy`).
    pub provider: String,
    /// 이 글을 놓으려고 새로 연 터미널이다.
    pub is_new_terminal: bool,
    /// 마지막으로 상태 줄에 알린 이유. 같은 이유를 판정마다 되풀이해 알리지 않으려고 쥔다.
    last_hold: Option<Hold>,
}

impl Held {
    pub fn new(
        text: String,
        kind: HeldKind,
        from_title: String,
        provider: String,
        is_new_terminal: bool,
    ) -> Self {
        Self { text, kind, from_title, provider, is_new_terminal, last_hold: None }
    }
}

/// 터미널 번호별로 들고 있는 글. 터미널 하나에 글 하나이고 새 글이 옛 글을 바꾼다.
#[derive(Debug, Default)]
pub struct HeldTexts {
    by_terminal: HashMap<u32, Held>,
}

impl HeldTexts {
    /// 터미널 `id`에 붙일 글을 들고 있는다. 앞서 들고 있던 글은 바뀐다.
    pub fn hold(
        &mut self,
        id: u32,
        held: Held,
    ) {
        self.by_terminal.insert(id, held);
    }

    pub fn get(
        &self,
        id: u32,
    ) -> Option<&Held> {
        self.by_terminal.get(&id)
    }

    /// 들고 있는 글을 꺼낸다(붙였거나 버릴 때).
    pub fn take(
        &mut self,
        id: u32,
    ) -> Option<Held> {
        self.by_terminal.remove(&id)
    }

    /// 같은 대화를 이어 열어 터미널 번호가 `old`에서 `new`로 바뀌었을 때 들고 있던 글을 새 번호로 옮긴다(새 터미널로 친다).
    pub fn move_terminal(
        &mut self,
        old: u32,
        new: u32,
    ) {
        if let Some(mut held) = self.by_terminal.remove(&old) {
            // 새로 뜬 CLI는 신뢰 창이 먼저 뜰 수 있어 새 터미널과 같이 단추로만 붙인다.
            held.is_new_terminal = true;
            self.by_terminal.insert(new, held);
        }
    }

    /// 글을 들고 있는 터미널 번호들(오름차순).
    pub fn ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.by_terminal.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    /// 판정이 `hold`로 나왔음을 알리고, 상태 줄에 새로 보일 글을 돌려준다. 앞서 알린 것과 같은 이유이거나 글이 없는 이유면 None이다.
    pub fn note_hold(
        &mut self,
        id: u32,
        hold: Hold,
    ) -> Option<String> {
        let held = self.by_terminal.get_mut(&id)?;
        let is_new = held.last_hold != Some(hold);
        held.last_hold = Some(hold);
        let tool = paddock_core::account_profile::provider_name(&held.provider).unwrap_or("The tool");
        is_new.then(|| hold_text(hold, tool, held.kind)).flatten()
    }
}

/// 글을 입력 줄에 놓았다고 상태 줄에 알린 기억: 어느 터미널에 어떤 글을 알렸는가.
///
/// 사용자가 Enter로 글을 실행하면 그 안내("… not run yet. Press Enter to run it.")는 사실이 아니게 된다.
/// 실행은 그 터미널이 직접 알린 상태(`signal`)가 `working`으로 바뀌는 것으로 안다. 신호 없는 추정(`activity`)은
/// 글을 붙이는 것만으로도 바뀌어 실행의 증거가 아니다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacedNotice {
    pub terminal: u32,
    text: String,
    /// 마지막으로 본 직접 신호가 `working`이었다. 이미 일하는 중에 놓은 글은 `working`이 이어지는 동안 실행으로 치지 않는다.
    was_working: bool,
}

impl PlacedNotice {
    /// `terminal`에 글을 놓고 `text`를 상태 줄에 알렸다. `signal`은 그때 그 터미널의 직접 신호다.
    pub fn new(
        terminal: u32,
        text: String,
        signal: Option<StatusState>,
    ) -> Self {
        Self { terminal, text, was_working: signal == Some(StatusState::Working) }
    }

    /// 그 터미널의 지금 직접 신호를 받는다. 직전까지 `working`이 아니다가 `working`이 되었으면(글이 실행되기 시작했으면) true다.
    ///
    /// Examples
    /// --------
    /// | 놓을 때 | 신호 순서                    | 결과 (신호마다)        |
    /// |---------|------------------------------|------------------------|
    /// | idle    | idle, working                | 거짓, 참               |
    /// | idle    | (없음), done                 | 거짓, 거짓             |
    /// | working | working, idle, working       | 거짓, 거짓, 참         |
    pub fn on_signal(
        &mut self,
        signal: Option<StatusState>,
    ) -> bool {
        let is_working = signal == Some(StatusState::Working);
        let is_started = is_working && !self.was_working;
        self.was_working = is_working;
        is_started
    }

    /// 상태 줄이 아직 이 안내와 똑같은가. 다른 안내로 바뀌었으면 지우면 안 된다.
    pub fn is_shown(
        &self,
        status: Option<&str>,
    ) -> bool {
        status == Some(self.text.as_str())
    }

    /// 같은 대화를 이어 열어 터미널 번호가 `old`에서 `new`로 바뀌면 기억도 새 번호를 따른다.
    pub fn move_terminal(
        &mut self,
        old: u32,
        new: u32,
    ) {
        if self.terminal == old {
            self.terminal = new;
        }
    }
}

/// 터미널 상태를 판정에 넘길 모양으로 옮긴다.
pub fn agent_now_of(state: &TerminalState) -> AgentNow<'_> {
    AgentNow {
        is_agent: state.is_agent,
        program: state.program.as_deref(),
        signal: state.signal.as_ref().map(|signal| signal.state),
        activity: state.activity,
    }
}

/// 글을 입력 줄에 놓았을 때의 상태 줄 글. Enter는 누르지 않았다는 것을 알린다.
///
/// Examples
/// --------
/// | 종류       | from_title | 결과                                                                           |
/// |------------|------------|--------------------------------------------------------------------------------|
/// | `Question` | (무관)     | `Your question is at the prompt, not run yet. Press Enter to run it.`          |
/// | `Handover` | (무관)     | `The handover is at the prompt, not run yet. Press Enter to run it.`           |
/// | `Answer`   | `Claude · Main` | `The answer from Claude · Main is at the prompt, not run yet. Press Enter to run it.` |
pub fn placed_text(
    kind: HeldKind,
    from_title: &str,
) -> String {
    let what = match kind {
        HeldKind::Question => "Your question".to_string(),
        HeldKind::Handover => "The handover".to_string(),
        HeldKind::Answer => format!("The answer from {from_title}"),
    };
    format!("{what} is at the prompt, not run yet. Press Enter to run it.")
}

/// 붙이지 못하고 들고 있는 이유의 상태 줄 글. 사용자가 그 터미널을 보고 있지 않은 이유(`NotWatched`)는 글이 없다.
/// `tool`은 받는 도구의 화면 이름(`Claude`·`Codex`·`Antigravity`)이다.
///
/// Examples
/// --------
/// | 이유                | kind       | 결과                                                                                     |
/// |---------------------|------------|------------------------------------------------------------------------------------------|
/// | `Starting`          | `Question` | `Waiting for Claude to start. The question will go to its prompt.`                       |
/// | `CannotTell`        | `Question` | `Paddock cannot tell when Claude is ready. Click Paste question when you see its prompt.` |
/// | `NeedsInput`        | `Handover` | `Claude needs your input first. The handover is waiting.`                                |
/// | `Working`           | `Answer`   | `Claude is busy. The answer is waiting.`                                                 |
/// | `OtherProgram`      | `Question` | `Claude is not running in this terminal. The question is waiting.`                       |
/// | `NotWrapped`        | `Question` | `Claude is not accepting pasted text. Restart it, then press Paste again.`                    |
/// | `NotWatched`        | 아무거나   | (없음)                                                                                   |
pub fn hold_text(
    hold: Hold,
    tool: &str,
    kind: HeldKind,
) -> Option<String> {
    let noun = kind.noun();
    match hold {
        Hold::Starting => Some(format!("Waiting for {tool} to start. The {noun} will go to its prompt.")),
        Hold::CannotTell => {
            Some(format!("Paddock cannot tell when {tool} is ready. Click Paste {noun} when you see its prompt."))
        }
        Hold::NewClaudeTerminal => Some(format!(
            "{tool} may still be asking to trust this folder. Click Paste {noun} when you see its prompt."
        )),
        Hold::NeedsInput => Some(format!("{tool} needs your input first. The {noun} is waiting.")),
        Hold::Working => Some(format!("{tool} is busy. The {noun} is waiting.")),
        Hold::OtherProgram => Some(format!("{tool} is not running in this terminal. The {noun} is waiting.")),
        Hold::NotWrapped => Some(agent_not_wrapped_text(tool)),
        Hold::NotWatched => None,
    }
}

/// 에이전트가 앞에 없고 터미널이 붙여넣기 감싸기를 쓰지 않아 글을 놓을 수 없을 때의 상태 줄 글. 도구를 먼저 띄우라고 알린다.
pub fn not_wrapped_text(tool: &str) -> String {
    format!("This terminal would run the text line by line. Start {tool} first.")
}

/// 에이전트가 이미 앞에 떠 있는데 붙여넣기 감싸기가 꺼져 있어 글을 놓을 수 없을 때의 상태 줄 글. 도구를 다시 켜라고 알린다.
pub fn agent_not_wrapped_text(tool: &str) -> String {
    format!("{tool} is not accepting pasted text. Restart it, then press Paste again.")
}

/// 들고 있던 글을 놓기 전에 터미널이 닫혔을 때의 상태 줄 글.
pub const CLOSED_TEXT: &str = "The terminal closed before the text was placed. Nothing was sent.";

#[cfg(test)]
mod tests {
    use super::*;

    fn held(kind: HeldKind) -> Held {
        Held::new("text".into(), kind, "Claude · Main".into(), "claude".into(), false)
    }

    #[test]
    fn a_terminal_holds_one_text_and_the_newer_one_replaces_it() {
        let mut texts = HeldTexts::default();
        texts.hold(3, held(HeldKind::Question));
        texts.hold(1, held(HeldKind::Handover));
        texts.hold(3, held(HeldKind::Answer));
        assert_eq!(texts.ids(), vec![1, 3]);
        assert_eq!(texts.get(3).map(|held| held.kind), Some(HeldKind::Answer));
        assert_eq!(texts.take(3).map(|held| held.kind), Some(HeldKind::Answer));
        assert!(texts.get(3).is_none() && texts.take(3).is_none());
    }

    #[test]
    fn a_moved_terminal_keeps_its_held_text() {
        let mut texts = HeldTexts::default();
        texts.hold(3, held(HeldKind::Question));
        texts.move_terminal(3, 8);
        assert_eq!(texts.ids(), vec![8]);
        assert!(texts.get(8).is_some_and(|held| held.is_new_terminal), "treated like a freshly opened terminal");
        texts.move_terminal(4, 9);
        assert_eq!(texts.ids(), vec![8], "a terminal without text moves nothing");
    }

    #[test]
    fn the_status_line_names_a_hold_reason_once_until_it_changes() {
        let mut texts = HeldTexts::default();
        texts.hold(1, held(HeldKind::Question));
        assert_eq!(texts.note_hold(1, Hold::Working).as_deref(), Some("Claude is busy. The question is waiting."));
        assert_eq!(texts.note_hold(1, Hold::Working), None);
        assert_eq!(
            texts.note_hold(1, Hold::NeedsInput).as_deref(),
            Some("Claude needs your input first. The question is waiting.")
        );
        // 보고 있지 않은 이유는 글이 없고, 그 사이에 이유가 바뀌었으므로 다시 일하는 중이 되면 또 알린다.
        assert_eq!(texts.note_hold(1, Hold::NotWatched), None);
        assert!(texts.note_hold(1, Hold::Working).is_some());
        assert_eq!(texts.note_hold(9, Hold::Working), None, "no held text on that terminal");
    }

    #[test]
    fn a_placed_notice_ends_when_the_direct_signal_turns_to_working() {
        let text = placed_text(HeldKind::Question, "x");
        let mut notice = PlacedNotice::new(4, text.clone(), Some(StatusState::Idle));
        assert!(!notice.on_signal(Some(StatusState::Idle)));
        assert!(!notice.on_signal(None), "no signal is no evidence of a run");
        assert!(notice.on_signal(Some(StatusState::Working)));
        assert!(!notice.on_signal(Some(StatusState::Working)), "it reports the start once");
        assert!(!notice.on_signal(Some(StatusState::Done)));
        assert!(notice.on_signal(Some(StatusState::Working)));
        // 일하는 중에 놓은 글은 그 신호가 이어지는 동안 실행으로 치지 않는다.
        let mut busy = PlacedNotice::new(4, text, Some(StatusState::Working));
        assert!(!busy.on_signal(Some(StatusState::Working)));
        assert!(!busy.on_signal(Some(StatusState::Idle)));
        assert!(busy.on_signal(Some(StatusState::Working)));
    }

    #[test]
    fn a_placed_notice_is_cleared_only_while_the_status_line_still_shows_it() {
        let text = placed_text(HeldKind::Handover, "x");
        let notice = PlacedNotice::new(4, text.clone(), None);
        assert!(notice.is_shown(Some(&text)));
        assert!(!notice.is_shown(Some("Copied 2 items into src")), "a newer status is kept");
        assert!(!notice.is_shown(None));
        // 같은 종류라도 글이 다른 안내(다른 터미널이 보낸 답)는 지우지 않는다.
        assert!(!notice.is_shown(Some(&placed_text(HeldKind::Answer, "Claude \u{b7} Main"))));
    }

    #[test]
    fn a_placed_notice_follows_a_moved_terminal() {
        let mut notice = PlacedNotice::new(4, "text".to_string(), None);
        notice.move_terminal(9, 10);
        assert_eq!(notice.terminal, 4, "another terminal's move changes nothing");
        notice.move_terminal(4, 10);
        assert_eq!(notice.terminal, 10);
    }

    #[test]
    fn the_button_and_status_texts_follow_the_kind() {
        assert_eq!(HeldKind::Question.paste_label(), "Paste question");
        assert_eq!(HeldKind::Handover.paste_label(), "Paste handover");
        assert_eq!(HeldKind::Answer.paste_label(), "Paste answer");
        assert_eq!(
            placed_text(HeldKind::Question, "x"),
            "Your question is at the prompt, not run yet. Press Enter to run it."
        );
        assert_eq!(
            placed_text(HeldKind::Handover, "x"),
            "The handover is at the prompt, not run yet. Press Enter to run it."
        );
        assert_eq!(
            placed_text(HeldKind::Answer, "Claude · Main"),
            "The answer from Claude · Main is at the prompt, not run yet. Press Enter to run it."
        );
    }

    #[test]
    fn every_hold_reason_but_not_watched_has_a_status_text() {
        let holds = [
            Hold::Starting,
            Hold::OtherProgram,
            Hold::Working,
            Hold::NeedsInput,
            Hold::CannotTell,
            Hold::NewClaudeTerminal,
            Hold::NotWrapped,
        ];
        for hold in holds {
            let text = hold_text(hold, "Claude", HeldKind::Handover).unwrap();
            assert!(text.contains("Claude"), "{hold:?}: {text}");
        }
        assert_eq!(hold_text(Hold::NotWatched, "Claude", HeldKind::Question), None);
        assert_eq!(
            hold_text(Hold::Starting, "Claude", HeldKind::Question).as_deref(),
            Some("Waiting for Claude to start. The question will go to its prompt.")
        );
        assert_eq!(
            hold_text(Hold::CannotTell, "Codex", HeldKind::Question).as_deref(),
            Some("Paddock cannot tell when Codex is ready. Click Paste question when you see its prompt.")
        );
        assert_eq!(not_wrapped_text("Claude"), "This terminal would run the text line by line. Start Claude first.");
        assert_eq!(
            agent_not_wrapped_text("Antigravity"),
            "Antigravity is not accepting pasted text. Restart it, then press Paste again."
        );
        assert_eq!(
            hold_text(Hold::NotWrapped, "Claude", HeldKind::Question).as_deref(),
            Some("Claude is not accepting pasted text. Restart it, then press Paste again.")
        );
    }
}
