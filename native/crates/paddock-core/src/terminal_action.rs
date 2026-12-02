//! 터미널 보기 안에서만 받는 조작의 규칙: 스크롤백 이동 키, 연달아 누른 횟수에 따른 선택 단위.
//!
//! 창 도구와 터미널 에뮬레이터의 타입을 모르는 순수 규칙이라 창 없이 시험한다.
//!
//! | 동작             | Windows·Linux         | macOS                 |
//! |------------------|-----------------------|-----------------------|
//! | 한 화면 위·아래  | Shift+PageUp·PageDown | Shift+PageUp·PageDown |
//! | 맨 위·맨 아래    | Shift+Home·End        | Shift+Home·End        |
use crate::key_encoding::KeyInput;

/// 터미널 보기가 스스로 처리하는 조작. 셸·프로그램에 바이트로 보내지 않는다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalAction {
    /// 스크롤백을 한 화면 위·아래로 움직인다.
    ScrollPageUp,
    ScrollPageDown,
    /// 스크롤백의 맨 위로 가거나 맨 아래(지금 화면)로 돌아온다.
    ScrollToTop,
    ScrollToBottom,
}

/// 키 누름이 터미널 보기가 처리할 조작이면 그 조작을, 아니면 None을 돌려준다. None인 키는 지금까지처럼 셸·프로그램으로 간다.
///
/// 스크롤백 이동 키(Shift+PageUp·PageDown·Home·End)는 대체 화면(`alt_screen`, vim·less 등)에서는 None이다 — 그 화면에는 스크롤백이 없고 프로그램이 키를 쓴다.
///
/// Examples
/// --------
/// | 키                 | 대체 화면 | 결과            |
/// |--------------------|-----------|-----------------|
/// | Shift+PageUp       | 아니오    | `ScrollPageUp`  |
/// | Shift+End          | 아니오    | `ScrollToBottom` |
/// | Shift+PageUp       | 예        | None(프로그램으로) |
/// | PageUp             | -         | None            |
pub fn terminal_action(
    input: &KeyInput<'_>,
    alt_screen: bool,
) -> Option<TerminalAction> {
    let shift_only = input.shift && !input.control && !input.alt && !input.command;
    let mut result = None;
    if shift_only && !alt_screen {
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

    fn key(name: &str) -> KeyInput<'_> {
        KeyInput { key: name, ..Default::default() }
    }

    #[test]
    fn test_shift_page_and_home_end_keys_move_the_scrollback_except_on_the_alternate_screen() {
        let shift = |name| KeyInput { shift: true, ..key(name) };
        let table = [
            ("pageup", TerminalAction::ScrollPageUp),
            ("pagedown", TerminalAction::ScrollPageDown),
            ("home", TerminalAction::ScrollToTop),
            ("end", TerminalAction::ScrollToBottom),
        ];
        for (name, expected) in table {
            assert_eq!(terminal_action(&shift(name), false), Some(expected), "{name}");
            // 대체 화면(vim·less)에서는 프로그램이 키를 받는다.
            assert_eq!(terminal_action(&shift(name), true), None, "{name}");
            // Shift 없는 키와 다른 수식 키가 더해진 키는 지금처럼 셸로 간다.
            assert_eq!(terminal_action(&key(name), false), None);
            assert_eq!(terminal_action(&KeyInput { control: true, ..shift(name) }, false), None);
            assert_eq!(terminal_action(&KeyInput { alt: true, ..shift(name) }, false), None);
            assert_eq!(terminal_action(&KeyInput { command: true, ..shift(name) }, false), None);
        }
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
