//! 터미널 보기 안에서만 받는 조작의 규칙: 전체 선택·지우기·스크롤백 이동 키, 우클릭 메뉴 항목, 연달아 누른 횟수에 따른 선택 단위.
//!
//! 창 도구와 터미널 에뮬레이터의 타입을 모르는 순수 규칙이라 창 없이 시험한다. 키 체계(`ShortcutScheme`)를 인자로 받아 두 체계를 한 운영체제에서 모두 시험한다.
//!
//! | 동작             | Windows·Linux       | macOS |
//! |------------------|---------------------|-------|
//! | 전체 선택        | Ctrl+Shift+A        | Cmd+A |
//! | 지우기           | Ctrl+Shift+K        | Cmd+K |
//! | 한 화면 위·아래  | Shift+PageUp·PageDown | Shift+PageUp·PageDown |
//! | 맨 위·맨 아래    | Shift+Home·End      | Shift+Home·End |
//!
//! Windows·Linux에서 평 Ctrl+A(줄 처음)·Ctrl+K(줄 끝까지 지우기)는 셸의 키라 가져가지 않는다. 앱 키의 관례(Ctrl+Shift+글자)를 따르고,
//! Ctrl+Shift+A는 Windows Terminal의 전체 선택, Ctrl+Shift+K는 Konsole의 지우기와 같은 키다. 두 키 모두 앱 단축키(`app_shortcut`)와 겹치지 않는다.
use crate::key_encoding::{KeyInput, ShortcutScheme};

/// 터미널 보기가 스스로 처리하는 조작. 셸·프로그램에 바이트로 보내지 않는다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalAction {
    /// 고른 글자를 클립보드에 복사한다.
    Copy,
    /// 클립보드의 글자(또는 파일 경로)를 붙여 넣는다.
    Paste,
    /// 스크롤백과 화면의 글자 전체를 고른다.
    SelectAll,
    /// 스크롤백과 화면을 비운다. 커서가 있는 줄(프롬프트)은 맨 위로 올려 남긴다.
    Clear,
    /// 스크롤백을 한 화면 위·아래로 움직인다.
    ScrollPageUp,
    ScrollPageDown,
    /// 스크롤백의 맨 위로 가거나 맨 아래(지금 화면)로 돌아온다.
    ScrollToTop,
    ScrollToBottom,
}

/// 키 누름이 터미널 보기가 처리할 조작이면 그 조작을, 아니면 None을 돌려준다. None인 키는 지금까지처럼 셸·프로그램으로 간다.
///
/// 스크롤백 이동 키(Shift+PageUp·PageDown·Home·End)와 지우기 키는 대체 화면(`alt_screen`, vim·less 등)에서는 None이다 — 그 화면에는 스크롤백이 없고
/// 화면은 프로그램이 그리므로, 키를 삼키지 않고 지금까지처럼 프로그램 쪽 길로 보낸다.
///
/// Examples
/// --------
/// | 체계    | 키                 | 대체 화면 | 결과            |
/// |---------|--------------------|-----------|-----------------|
/// | Ctrl    | Ctrl+Shift+A       | -         | `SelectAll`     |
/// | Ctrl    | Ctrl+Shift+K       | 아니오    | `Clear`         |
/// | 둘 다   | 지우기 키          | 예        | None(프로그램으로) |
/// | Ctrl    | Ctrl+A · Ctrl+K    | -         | None(셸의 키)   |
/// | Command | Cmd+A · Cmd+K      | -         | `SelectAll` · `Clear` |
/// | Command | Ctrl+A             | -         | None(셸의 키)   |
/// | 둘 다   | Shift+PageUp       | 아니오    | `ScrollPageUp`  |
/// | 둘 다   | Shift+End          | 아니오    | `ScrollToBottom` |
/// | 둘 다   | Shift+PageUp       | 예        | None(프로그램으로) |
/// | 둘 다   | PageUp             | -         | None            |
pub fn terminal_action(
    input: &KeyInput<'_>,
    alt_screen: bool,
    scheme: ShortcutScheme,
) -> Option<TerminalAction> {
    // 앱 키: Windows·Linux는 Ctrl+Shift, macOS는 Shift 없는 Cmd다.
    let app_key = scheme.primary(input)
        && !input.alt
        && match scheme {
            ShortcutScheme::Ctrl => input.shift,
            ShortcutScheme::Command => !input.shift,
        };
    let shift_only = input.shift && !input.control && !input.alt && !input.command;
    let mut result = None;
    if app_key {
        result = match input.key {
            "a" => Some(TerminalAction::SelectAll),
            "k" if !alt_screen => Some(TerminalAction::Clear),
            _ => None,
        };
    } else if shift_only && !alt_screen {
        result = match input.key {
            "pageup" => Some(TerminalAction::ScrollPageUp),
            "pagedown" => Some(TerminalAction::ScrollPageDown),
            "home" => Some(TerminalAction::ScrollToTop),
            "end" => Some(TerminalAction::ScrollToBottom),
            _ => None,
        };
    }
    result
}

/// 터미널 우클릭 메뉴의 항목 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalMenuItem {
    pub label: &'static str,
    /// 이름 오른쪽에 흐리게 보이는 같은 일의 키(`Ctrl+Shift+A`·`⌘A`).
    pub keys: &'static str,
    pub action: TerminalAction,
    /// 거짓이면 흐리게 보이고 눌러도 아무 일 없다.
    pub enabled: bool,
}

/// 터미널 우클릭 메뉴의 항목들: `Copy`·`Paste`·`Select All`·`Clear`. `Copy`는 복사할 글자가 있을 때(`has_selection`)만 켜진다.
///
/// Examples
/// --------
/// | 체계    | 고른 글자 | 결과(이름, 키, 켜짐)                                                             |
/// |---------|-----------|----------------------------------------------------------------------------------|
/// | Ctrl    | 있음      | Copy Ctrl+C 켬, Paste Ctrl+V 켬, Select All Ctrl+Shift+A 켬, Clear Ctrl+Shift+K 켬 |
/// | Ctrl    | 없음      | Copy만 꺼짐                                                                      |
/// | Command | 있음      | Copy ⌘C, Paste ⌘V, Select All ⌘A, Clear ⌘K                                       |
pub fn terminal_menu_items(
    has_selection: bool,
    scheme: ShortcutScheme,
) -> Vec<TerminalMenuItem> {
    let keys = |ctrl: &'static str, command: &'static str| match scheme {
        ShortcutScheme::Ctrl => ctrl,
        ShortcutScheme::Command => command,
    };
    let item = |label, keys, action| TerminalMenuItem { label, keys, action, enabled: true };
    vec![
        TerminalMenuItem { enabled: has_selection, ..item("Copy", keys("Ctrl+C", "\u{2318}C"), TerminalAction::Copy) },
        item("Paste", keys("Ctrl+V", "\u{2318}V"), TerminalAction::Paste),
        item("Select All", keys("Ctrl+Shift+A", "\u{2318}A"), TerminalAction::SelectAll),
        item("Clear", keys("Ctrl+Shift+K", "\u{2318}K"), TerminalAction::Clear),
    ]
}

/// 마우스 누름이 터미널 우클릭 메뉴를 여는지. 오른쪽 단추이거나, macOS에서 Ctrl을 누른 채 왼쪽 단추를 누른 것이다(macOS의 보조 클릭 관례).
/// 프로그램이 마우스를 받는 중인지는 부르는 쪽이 먼저 따진다.
///
/// Examples
/// --------
/// | 체계    | 단추   | Ctrl | 결과  |
/// |---------|--------|------|-------|
/// | 둘 다   | 오른쪽 | -    | true  |
/// | Command | 왼쪽   | 예   | true  |
/// | Ctrl    | 왼쪽   | 예   | false |
/// | 둘 다   | 왼쪽   | 아니오 | false |
pub fn opens_terminal_menu(
    right_button: bool,
    control: bool,
    scheme: ShortcutScheme,
) -> bool {
    right_button || (control && scheme == ShortcutScheme::Command)
}

/// 같은 자리를 연달아 누른 횟수가 정하는 글자 선택 단위.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionUnit {
    /// 한 번 누름: 끄는 만큼 글자 단위로 고른다.
    Character,
    /// 두 번 누름: 누른 자리의 단어를 고르고, 끌면 단어 단위로 늘린다.
    Word,
    /// 세 번 이상 누름: 누른 줄 전체(자동 줄바꿈으로 이어진 줄 포함)를 고르고, 끌면 줄 단위로 늘린다.
    Line,
}

/// 연달아 누른 횟수(`click_count`)의 선택 단위. 세 번을 넘으면 줄 단위 그대로다(alacritty·xterm.js와 같다).
///
/// Examples
/// --------
/// | click_count | 결과        |
/// |-------------|-------------|
/// | 0·1         | `Character` |
/// | 2           | `Word`      |
/// | 3·4         | `Line`      |
pub fn selection_unit(click_count: usize) -> SelectionUnit {
    match click_count {
        0 | 1 => SelectionUnit::Character,
        2 => SelectionUnit::Word,
        _ => SelectionUnit::Line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: ShortcutScheme = ShortcutScheme::Command;
    const CTRL: ShortcutScheme = ShortcutScheme::Ctrl;

    fn key(name: &str) -> KeyInput<'_> {
        KeyInput { key: name, ..Default::default() }
    }

    #[test]
    fn test_select_all_and_clear_use_ctrl_shift_on_windows_and_linux_and_leave_plain_ctrl_to_the_shell() {
        let ctrl_shift = |name| KeyInput { control: true, shift: true, ..key(name) };
        let ctrl = |name| KeyInput { control: true, ..key(name) };
        assert_eq!(terminal_action(&ctrl_shift("a"), false, CTRL), Some(TerminalAction::SelectAll));
        assert_eq!(terminal_action(&ctrl_shift("k"), false, CTRL), Some(TerminalAction::Clear));
        // 대체 화면에서 지우기 키는 삼키지 않고 프로그램으로 보낸다. 전체 선택은 대체 화면에서도 된다.
        assert_eq!(terminal_action(&ctrl_shift("k"), true, CTRL), None);
        assert_eq!(terminal_action(&ctrl_shift("a"), true, CTRL), Some(TerminalAction::SelectAll));
        // 평 Ctrl+A·Ctrl+K는 셸의 줄 처음·줄 끝까지 지우기다.
        assert_eq!(terminal_action(&ctrl("a"), false, CTRL), None);
        assert_eq!(terminal_action(&ctrl("k"), false, CTRL), None);
        // Alt·Win이 더해지면 아니다.
        assert_eq!(terminal_action(&KeyInput { alt: true, ..ctrl_shift("a") }, false, CTRL), None);
        assert_eq!(terminal_action(&KeyInput { command: true, ..ctrl_shift("a") }, false, CTRL), None);
        // Windows·Linux 체계에서 Win+A는 시스템 몫이다.
        assert_eq!(terminal_action(&KeyInput { command: true, ..key("a") }, false, CTRL), None);
    }

    #[test]
    fn test_select_all_and_clear_are_cmd_a_and_cmd_k_on_macos_and_ctrl_keys_stay_with_the_shell() {
        let cmd = |name| KeyInput { command: true, ..key(name) };
        assert_eq!(terminal_action(&cmd("a"), false, MAC), Some(TerminalAction::SelectAll));
        assert_eq!(terminal_action(&cmd("k"), false, MAC), Some(TerminalAction::Clear));
        assert_eq!(terminal_action(&cmd("k"), true, MAC), None);
        assert_eq!(terminal_action(&KeyInput { shift: true, ..cmd("a") }, false, MAC), None);
        assert_eq!(terminal_action(&KeyInput { control: true, ..key("a") }, false, MAC), None);
        assert_eq!(terminal_action(&KeyInput { control: true, shift: true, ..key("k") }, false, MAC), None);
    }

    #[test]
    fn test_shift_page_and_home_end_keys_move_the_scrollback_except_on_the_alternate_screen() {
        let shift = |name| KeyInput { shift: true, ..key(name) };
        for scheme in [CTRL, MAC] {
            let table = [
                ("pageup", TerminalAction::ScrollPageUp),
                ("pagedown", TerminalAction::ScrollPageDown),
                ("home", TerminalAction::ScrollToTop),
                ("end", TerminalAction::ScrollToBottom),
            ];
            for (name, expected) in table {
                assert_eq!(terminal_action(&shift(name), false, scheme), Some(expected), "{name} {scheme:?}");
                // 대체 화면(vim·less)에서는 프로그램이 키를 받는다.
                assert_eq!(terminal_action(&shift(name), true, scheme), None, "{name} {scheme:?}");
                // Shift 없는 키와 다른 수식 키가 더해진 키는 지금처럼 셸로 간다.
                assert_eq!(terminal_action(&key(name), false, scheme), None);
                assert_eq!(terminal_action(&KeyInput { control: true, ..shift(name) }, false, scheme), None);
                assert_eq!(terminal_action(&KeyInput { alt: true, ..shift(name) }, false, scheme), None);
                assert_eq!(terminal_action(&KeyInput { command: true, ..shift(name) }, false, scheme), None);
            }
        }
    }

    #[test]
    fn test_terminal_keys_do_not_overlap_the_app_shortcuts() {
        use crate::app_shortcut::app_shortcut;
        let keys = [
            (KeyInput { control: true, shift: true, ..key("a") }, CTRL),
            (KeyInput { control: true, shift: true, ..key("k") }, CTRL),
            (KeyInput { command: true, ..key("a") }, MAC),
            (KeyInput { command: true, ..key("k") }, MAC),
        ];
        for (input, scheme) in keys {
            assert!(terminal_action(&input, false, scheme).is_some(), "{input:?}");
            assert_eq!(app_shortcut(&input, scheme), None, "{input:?}");
        }
    }

    #[test]
    fn test_the_menu_lists_copy_paste_select_all_and_clear_and_copy_needs_a_selection() {
        let rows = |has_selection, scheme| {
            terminal_menu_items(has_selection, scheme)
                .into_iter()
                .map(|item| (item.label, item.keys, item.enabled))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            rows(true, CTRL),
            [
                ("Copy", "Ctrl+C", true),
                ("Paste", "Ctrl+V", true),
                ("Select All", "Ctrl+Shift+A", true),
                ("Clear", "Ctrl+Shift+K", true)
            ]
        );
        assert_eq!(
            rows(false, MAC),
            [
                ("Copy", "\u{2318}C", false),
                ("Paste", "\u{2318}V", true),
                ("Select All", "\u{2318}A", true),
                ("Clear", "\u{2318}K", true)
            ]
        );
        let actions: Vec<TerminalAction> =
            terminal_menu_items(true, CTRL).into_iter().map(|item| item.action).collect();
        assert_eq!(
            actions,
            [TerminalAction::Copy, TerminalAction::Paste, TerminalAction::SelectAll, TerminalAction::Clear]
        );
    }

    #[test]
    fn test_the_menu_opens_on_a_right_click_or_a_control_click_on_macos() {
        assert!(opens_terminal_menu(true, false, CTRL));
        assert!(opens_terminal_menu(true, false, MAC));
        assert!(opens_terminal_menu(false, true, MAC));
        // Windows·Linux의 Ctrl+클릭은 링크 열기 키라 메뉴가 아니다.
        assert!(!opens_terminal_menu(false, true, CTRL));
        assert!(!opens_terminal_menu(false, false, MAC));
    }

    #[test]
    fn test_double_click_selects_a_word_and_triple_click_a_line() {
        assert_eq!(selection_unit(0), SelectionUnit::Character);
        assert_eq!(selection_unit(1), SelectionUnit::Character);
        assert_eq!(selection_unit(2), SelectionUnit::Word);
        assert_eq!(selection_unit(3), SelectionUnit::Line);
        assert_eq!(selection_unit(4), SelectionUnit::Line, "a fourth click keeps the line");
    }
}
