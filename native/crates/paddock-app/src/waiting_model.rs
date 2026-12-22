//! 기다리는 터미널로 가기의 화면 없는 판단: 출발한 자리, 사용자가 들른 곳에 아직 있는지, 입력 종류, 단추 글자, 단축키 녹음.
//!
//! 창을 만지는 동작은 `waiting_flow`가 하고, 여기 함수는 값만 받아 값을 돌려준다.
use std::collections::BTreeMap;

use paddock_core::key_chord::KeyChord;
use paddock_core::key_encoding::{KeyInput, ShortcutScheme};
use paddock_core::theme::waiting_button;
use paddock_core::waiting::InputKind;
use paddock_core::work_model::GroupKey;

/// 출발한 자리의 파일. 탭 번호는 다른 탭을 닫으면 바뀌므로, 바뀌지 않는 묶음 이름표와 탭 열쇠로 가리킨다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileSpot {
    /// 본 창의 파일 칸.
    Pane { group: GroupKey, key: String },
    /// 파일 분리 창.
    Window { key: String },
}

/// 들르기를 시작한 자리. 돌아갈 때 터미널을 골라 묶음을 되살린 뒤 파일을 고른다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spot {
    /// 그때 고른 터미널. 파일 분리 창에서 시작했으면 None이다.
    pub terminal: Option<u32>,
    /// 파일 탭이 키를 받고 있었으면 그 파일.
    pub file: Option<FileSpot>,
    /// 분리 창에서 시작했을 때 본 창이 보고 있던 자리. 본 창에서 시작했으면 None이다.
    pub main: Option<Box<Spot>>,
}

impl Spot {
    /// 사용자가 보고 있던 터미널. 파일을 보고 있었으면 None이라, 옆 터미널도 들를 곳이 된다.
    pub fn viewed_terminal(&self) -> Option<u32> {
        self.terminal.filter(|_| self.file.is_none())
    }

    /// 탭의 터미널 `old`가 `new`로 바뀌었다. 터미널 번호와 그 번호를 이름표로 쓰는 묶음을 옮긴다.
    pub fn replace_terminal(
        &mut self,
        old: u32,
        new: u32,
    ) {
        if self.terminal == Some(old) {
            self.terminal = Some(new);
        }
        if let Some(FileSpot::Pane { group, .. }) = &mut self.file
            && *group == GroupKey::Group(old)
        {
            *group = GroupKey::Group(new);
        }
        if let Some(main) = &mut self.main {
            main.replace_terminal(old, new);
        }
    }
}

/// 지난 확인(`known`)에 있던 터미널 중 닫힌 번호. 값은 터미널을 쥔 데몬의 식별 글자다.
///
/// 새 데몬은 번호를 1부터 다시 매기므로, 번호가 남아 있어도 데몬이 다르면 다른 터미널이다.
pub fn closed_terminals(
    known: &BTreeMap<u32, String>,
    open: &BTreeMap<u32, String>,
) -> Vec<u32> {
    known.iter().filter(|(id, daemon)| open.get(*id) != Some(*daemon)).map(|(id, _)| *id).collect()
}

/// 지금 활성인 Paddock 창.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveWindow {
    Main,
    /// 터미널 분리 창(터미널 번호).
    Terminal(u32),
    /// 파일 분리 창.
    File,
    /// 다른 앱을 쓰고 있다.
    None,
}

/// 들른 터미널과 본 창의 지금 모습.
#[derive(Clone, Copy, Debug)]
pub struct Whereabouts {
    pub current: u32,
    pub is_current_detached: bool,
    /// 본 창이 고른 터미널.
    pub selected: Option<u32>,
    pub is_file_active: bool,
    pub active_window: ActiveWindow,
    /// 들른 터미널이 있는 창이 활성이 된 것을 본 적이 있는지. 창 활성화는 늦게 반영되므로, 그 전의 다른 활성 창은
    /// 사용자가 옮긴 것으로 보지 않는다.
    pub has_arrived: bool,
}

impl Whereabouts {
    /// 들른 터미널이 있는 창이 지금 활성인지.
    pub fn is_arriving(&self) -> bool {
        match self.active_window {
            ActiveWindow::Main => !self.is_current_detached,
            ActiveWindow::Terminal(id) => id == self.current,
            ActiveWindow::File | ActiveWindow::None => false,
        }
    }

    /// 사용자가 들른 터미널에 아직 있는지. 거짓이면 직접 다른 곳으로 옮긴 것이라 돌아가지 않는다.
    ///
    /// 분리 창의 터미널은 본 창이 고를 수 없으므로 활성 창으로만 본다.
    ///
    /// Examples
    /// --------
    /// | 들른 터미널 | 활성 창      | 본 창의 선택      | 결과    |
    /// |-------------|--------------|-------------------|---------|
    /// | 본 창 3     | 본 창        | 터미널 3          | `true`  |
    /// | 본 창 3     | 본 창        | 파일 탭           | `false` |
    /// | 본 창 3     | 분리 창 5    | 터미널 3          | `false` |
    /// | 분리 창 5   | 분리 창 5    | (무관)            | `true`  |
    /// | 분리 창 5   | 본 창        | (무관)            | `false` |
    pub fn is_still_there(&self) -> bool {
        let is_selected = self.selected == Some(self.current) && !self.is_file_active;
        let is_selection_kept = self.is_current_detached || is_selected;
        let is_elsewhere = self.has_arrived && self.active_window != ActiveWindow::None && !self.is_arriving();
        is_selection_kept && !is_elsewhere
    }
}

/// 키 하나로 터미널에 나가는 바이트의 종류. `composed`는 그 키가 함께 확정한 조합 글자, `key`는 키 자체의 바이트다.
///
/// Examples
/// --------
/// | 조합 글자 | 키     | 결과    |
/// |-----------|--------|---------|
/// | 없음      | `\r`   | `Enter` |
/// | `한`      | `\r`   | `Enter` |
/// | `한`      | `\x1b` | `Other` |
/// | 없음      | `1`    | `Digit` |
pub fn key_input_kind(
    composed: &[u8],
    key: &[u8],
) -> InputKind {
    let kind = InputKind::of(key);
    if composed.is_empty() || kind == InputKind::Enter { kind } else { InputKind::Other }
}

/// 탭 줄의 waiting 단추에 보일 것.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ButtonText {
    pub count: String,
    /// 창이 좁으면 None이다.
    pub shortcut: Option<String>,
    /// 기다리는 터미널이 없어 흐리게 보인다.
    pub is_dim: bool,
}

/// 기다리는 수와 본문 폭(배율을 뺀 값)으로 정한 단추 글자.
pub fn button_text(
    n_waiting: usize,
    body_width: f32,
    chord: &KeyChord,
    scheme: ShortcutScheme,
) -> ButtonText {
    ButtonText {
        count: format!("{n_waiting} waiting"),
        shortcut: (body_width >= waiting_button::SHORTCUT_MIN_BODY_WIDTH).then(|| chord.label(scheme)),
        is_dim: n_waiting == 0,
    }
}

/// 새 단축키를 기다리는 중의 상태.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recording {
    /// 마지막으로 누른 키를 받지 못한 이유.
    pub message: Option<&'static str>,
}

/// 녹음 중의 키 누름 하나가 만드는 일.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recorded {
    /// 녹음을 그만둔다.
    Cancel,
    /// 이 설정 글자를 저장하고 녹음을 마친다.
    Save(String),
    /// 받을 수 없는 키라 이유를 보이고 계속 기다린다.
    Refuse(&'static str),
}

/// 녹음 중에 누른 키를 판정한다. 보조 키 없는 Esc는 취소다.
pub fn recorded(
    input: &KeyInput<'_>,
    scheme: ShortcutScheme,
) -> Recorded {
    let is_plain = !(input.control || input.alt || input.shift || input.command);
    if input.key == "escape" && is_plain {
        Recorded::Cancel
    } else {
        match KeyChord::from_input(input).and_then(|chord| chord.check(scheme).map(|()| chord)) {
            Ok(chord) => Recorded::Save(chord.to_setting()),
            Err(error) => Recorded::Refuse(error.message()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whereabouts(
        is_current_detached: bool,
        selected: u32,
        is_file_active: bool,
        active_window: ActiveWindow,
    ) -> Whereabouts {
        Whereabouts {
            current: 3,
            is_current_detached,
            selected: Some(selected),
            is_file_active,
            active_window,
            has_arrived: true,
        }
    }

    #[test]
    fn test_a_file_being_viewed_leaves_no_viewed_terminal() {
        let mut spot = Spot { terminal: Some(1), file: None, main: None };
        assert_eq!(spot.viewed_terminal(), Some(1));
        spot.file = Some(FileSpot::Window { key: "/a".to_string() });
        assert_eq!(spot.viewed_terminal(), None);
    }

    #[test]
    fn test_replacing_a_terminal_renumbers_the_spot_and_the_main_window_spot() {
        let pane = |root| Some(FileSpot::Pane { group: GroupKey::Group(root), key: "/a".to_string() });
        let main = Spot { terminal: Some(1), file: pane(1), main: None };
        let mut spot = Spot { terminal: Some(1), file: None, main: Some(Box::new(main)) };
        spot.replace_terminal(1, 10);
        let main = Spot { terminal: Some(10), file: pane(10), main: None };
        assert_eq!(spot, Spot { terminal: Some(10), file: None, main: Some(Box::new(main)) });
        spot.replace_terminal(2, 20);
        assert_eq!(spot.terminal, Some(10));
    }

    #[test]
    fn test_a_number_reused_by_another_daemon_counts_as_closed() {
        let terminals = |list: &[(u32, &str)]| list.iter().map(|(id, daemon)| (*id, daemon.to_string())).collect();
        let known: BTreeMap<u32, String> = terminals(&[(1, "a"), (2, "a"), (3, "a")]);
        let open = terminals(&[(1, "b"), (2, "a")]);
        assert_eq!(closed_terminals(&known, &open), [1, 3]);
    }

    #[test]
    fn test_moving_by_hand_is_told_apart_from_staying_on_the_visited_terminal() {
        assert!(whereabouts(false, 3, false, ActiveWindow::Main).is_still_there());
        assert!(whereabouts(false, 3, false, ActiveWindow::None).is_still_there());
        assert!(!whereabouts(false, 4, false, ActiveWindow::Main).is_still_there());
        assert!(!whereabouts(false, 3, true, ActiveWindow::Main).is_still_there());
        assert!(!whereabouts(false, 3, false, ActiveWindow::Terminal(5)).is_still_there());
        assert!(whereabouts(true, 4, false, ActiveWindow::Terminal(3)).is_still_there());
        assert!(!whereabouts(true, 4, false, ActiveWindow::Main).is_still_there());
    }

    #[test]
    fn test_another_active_window_does_not_count_before_the_visited_window_has_been_active() {
        let mut before = whereabouts(true, 4, false, ActiveWindow::Main);
        before.has_arrived = false;
        assert!(before.is_still_there());
        assert!(!before.is_arriving());
    }

    #[test]
    fn test_enter_that_also_commits_composed_text_is_enter() {
        assert_eq!(key_input_kind(b"", b"\r"), InputKind::Enter);
        assert_eq!(key_input_kind("한".as_bytes(), b"\r"), InputKind::Enter);
        assert_eq!(key_input_kind("한".as_bytes(), b"\x1b"), InputKind::Other);
        assert_eq!(key_input_kind("한".as_bytes(), b""), InputKind::Other);
        assert_eq!(key_input_kind(b"", b"1"), InputKind::Digit);
    }

    #[test]
    fn test_the_button_dims_at_zero_and_drops_the_shortcut_when_narrow() {
        let chord = KeyChord::default();
        let wide = button_text(0, waiting_button::SHORTCUT_MIN_BODY_WIDTH, &chord, ShortcutScheme::Ctrl);
        assert_eq!(
            wide,
            ButtonText { count: "0 waiting".to_string(), shortcut: Some("Ctrl+Tab".to_string()), is_dim: true }
        );
        let narrow = button_text(2, waiting_button::SHORTCUT_MIN_BODY_WIDTH - 1.0, &chord, ShortcutScheme::Ctrl);
        assert_eq!(narrow, ButtonText { count: "2 waiting".to_string(), shortcut: None, is_dim: false });
    }

    #[test]
    fn test_recording_cancels_on_escape_saves_an_acceptable_key_and_keeps_waiting_otherwise() {
        let scheme = ShortcutScheme::Ctrl;
        let escape = KeyInput { key: "escape", ..Default::default() };
        assert_eq!(recorded(&escape, scheme), Recorded::Cancel);
        let tab = KeyInput { key: "tab", control: true, ..Default::default() };
        assert_eq!(recorded(&tab, scheme), Recorded::Save("ctrl+tab".to_string()));
        let letter = KeyInput { key: "j", ..Default::default() };
        assert_eq!(recorded(&letter, scheme), Recorded::Refuse("Add Ctrl, Alt or Cmd"));
    }
}
