//! 키 입력 → 터미널로 보낼 바이트. 창 도구와 터미널 에뮬레이터의 타입을 모르고, 모드 플래그는 bool로 받는다.

/// 한 번의 키 누름. 창 도구가 준 값을 그대로 옮겨 담는다.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyInput<'a> {
    /// 키 이름(`enter`, `up`, `a`, `space` …).
    pub key: &'a str,
    /// 이 누름이 만든 글자. 글자를 만들지 않는 키는 None이다.
    pub key_char: Option<&'a str>,
    pub control: bool,
    pub shift: bool,
    pub alt: bool,
    /// macOS의 Cmd(Windows의 Win 키). `encode_key`는 읽지 않고, 앱 단축키·클립보드 키 판정과 `terminal_key_bytes`가 읽는다.
    pub command: bool,
}

/// 앱 단축키의 수식 키 체계. Windows·Linux는 Ctrl(셸과 겹치지 않게 Shift를 더한다), macOS는 Cmd다.
/// macOS에서 Ctrl 조합은 앱이 가로채지 않고 모두 터미널로 간다(Terminal·iTerm과 같다).
/// 두 체계의 규칙을 한 운영체제에서 모두 시험할 수 있게, 키 판정 함수는 체계를 인자로 받는다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutScheme {
    /// Windows·Linux: Ctrl이 앱 키의 수식 키다.
    Ctrl,
    /// macOS: Cmd가 앱 키의 수식 키다.
    Command,
}

impl ShortcutScheme {
    /// 이 실행 파일이 도는 운영체제의 체계.
    pub const NATIVE: Self = if cfg!(target_os = "macos") { Self::Command } else { Self::Ctrl };

    /// Cmd(Win) 키가 든 키 누름을 앱이 처리하는지. Cmd 체계는 처리하고, Ctrl 체계(Windows·Linux)는 Win 키 조합을 시스템 몫으로 보고 건드리지 않는다.
    pub fn accepts_command_key(
        self,
        command: bool,
    ) -> bool {
        self == Self::Command || !command
    }

    /// 이 체계의 수식 키만 눌렸는지. Ctrl 체계는 Ctrl이 있고 Cmd·Win이 없을 때, Cmd 체계는 Cmd가 있고 Ctrl이 없을 때 참이다. Shift·Alt는 보지 않는다.
    pub fn primary(
        self,
        input: &KeyInput<'_>,
    ) -> bool {
        match self {
            Self::Ctrl => input.control && !input.command,
            Self::Command => input.command && !input.control,
        }
    }
}

/// 키 누름이 터미널에 보낼 바이트. 보낼 것이 없는 키(수정 키만 누름 등)는 None이다.
///
/// `app_cursor`는 터미널 프로그램이 커서 키를 애플리케이션 모드로 바꿨는지다 — 방향키·Home·End가 `ESC [` 대신 `ESC O`로 나간다.
///
/// Examples
/// --------
/// | 입력                       | app_cursor | 결과             |
/// |----------------------------|------------|------------------|
/// | `enter`                    | -          | `\r`             |
/// | `up`                       | false      | `ESC [ A`        |
/// | `up`                       | true       | `ESC O A`        |
/// | Ctrl + `c`                 | -          | `0x03`           |
/// | Ctrl + `[`                 | -          | `0x1b`           |
/// | Alt + 글자 `x`             | -          | `ESC x`          |
/// | Alt + `backspace`          | -          | `ESC 0x7f`       |
/// | Alt + `left`               | -          | `ESC [ 1 ; 3 D`  |
/// | `f2`                       | -          | `ESC O Q`        |
/// | `f5`                       | -          | `ESC [ 15 ~`     |
/// | `shift` 하나               | -          | `None`           |
pub fn encode_key(
    input: &KeyInput<'_>,
    app_cursor: bool,
) -> Option<Vec<u8>> {
    let csi = |c: char| {
        if input.alt {
            format!("\x1b[1;3{c}")
        } else if app_cursor {
            format!("\x1bO{c}")
        } else {
            format!("\x1b[{c}")
        }
    };
    // `~`로 끝나는 편집 키. Alt는 수정 키 번호 3을 넣는다.
    let tilde = |n: u8| if input.alt { format!("\x1b[{n};3~") } else { format!("\x1b[{n}~") };
    // 한 바이트로 나가는 이름 키는 Alt를 누르면 ESC가 앞에 붙는다.
    let alt_prefix = if input.alt { "\x1b" } else { "" };
    let named: Option<String> = match input.key {
        "enter" => Some(format!("{alt_prefix}\r")),
        "tab" if input.shift => Some("\x1b[Z".into()),
        "tab" => Some(format!("{alt_prefix}\t")),
        "backspace" => Some(format!("{alt_prefix}\x7f")),
        "escape" => Some(format!("{alt_prefix}\x1b")),
        "up" => Some(csi('A')),
        "down" => Some(csi('B')),
        "right" => Some(csi('C')),
        "left" => Some(csi('D')),
        "home" => Some(csi('H')),
        "end" => Some(csi('F')),
        "pageup" => Some(tilde(5)),
        "pagedown" => Some(tilde(6)),
        "delete" => Some(tilde(3)),
        "insert" => Some(tilde(2)),
        "space" if input.control => Some(format!("{alt_prefix}\0")),
        // 기능 키: F1~F4는 `ESC O P..S`(Alt는 `ESC [ 1 ; 3 P..S`), F5~F12는 `~`로 끝나는 번호 키다(xterm과 같은 번호).
        name if name.starts_with('f') && name[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) => {
            let n: u8 = name[1..].parse().unwrap_or(1);
            match n {
                1..=4 => {
                    let letter = ['P', 'Q', 'R', 'S'][usize::from(n - 1)];
                    Some(if input.alt { format!("\x1b[1;3{letter}") } else { format!("\x1bO{letter}") })
                }
                _ => Some(tilde([15, 17, 18, 19, 20, 21, 23, 24][usize::from(n - 5)])),
            }
        }
        _ => None,
    };
    let key = input.key.as_bytes();
    let mut result = named.map(String::into_bytes);
    if result.is_none() && input.control && key.len() == 1 {
        // Ctrl+글자는 0x01~0x1a, Ctrl+[ \\ ] ^ _ / 와 Ctrl+숫자·기호는 0x1b~0x1f·0x00·0x7f 제어 바이트다.
        let control_byte = match key[0] {
            letter if letter.is_ascii_alphabetic() => Some(letter.to_ascii_lowercase() - b'a' + 1),
            b'[' => Some(0x1b),
            b'\\' => Some(0x1c),
            b']' => Some(0x1d),
            b'^' => Some(0x1e),
            b'_' | b'/' | b'7' | b'-' => Some(0x1f),
            // xterm 관례: Ctrl+2·Ctrl+@는 NUL, Ctrl+3~6은 ESC·FS·GS·RS, Ctrl+8·Ctrl+?는 DEL이다.
            b'2' | b'@' => Some(0x00),
            b'3' => Some(0x1b),
            b'4' => Some(0x1c),
            b'5' => Some(0x1d),
            b'6' => Some(0x1e),
            b'8' | b'?' => Some(0x7f),
            _ => None,
        };
        result = control_byte.map(|byte| {
            let mut out = Vec::new();
            if input.alt {
                out.push(0x1b);
            }
            out.push(byte);
            out
        });
    }
    if result.is_none() {
        result = input.key_char.map(|text| {
            let mut out = Vec::new();
            if input.alt {
                out.push(0x1b);
            }
            out.extend_from_slice(text.as_bytes());
            out
        });
    }
    result
}

/// 클립보드 키가 하는 일.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardKey {
    /// 선택한 글자를 클립보드로 복사한다.
    Copy,
    /// 클립보드 글자를 터미널에 붙여넣는다.
    Paste,
}

/// 키 누름이 복사·붙여넣기인지. 아니면 None이고, 그 키는 터미널로 간다.
///
/// Windows·Linux(`Ctrl` 체계)는 기존 앱(Theia)과 같다: Ctrl+C는 선택한 글자가 있을 때만 복사이고 없으면 셸의 `^C`다. Ctrl+V는 붙여넣기다.
/// `Ctrl+Insert`(복사)·`Ctrl+Shift+V`·`Shift+Insert`(붙여넣기)는 보조 키다. `Ctrl+Shift+C`는 옆 칸 분할 키라 복사가 아니다.
/// macOS(`Command` 체계)는 Cmd+C(선택이 없으면 아무 일 없음)·Cmd+V다. Ctrl+C·Ctrl+V는 터미널의 `^C`·`^V`로 간다. `Shift+Insert`는 두 체계 공통이다.
///
/// Examples
/// --------
/// | 체계    | 키               | 선택 있음 | 결과           |
/// |---------|------------------|-----------|----------------|
/// | Ctrl    | Ctrl+C           | 예        | `Copy`         |
/// | Ctrl    | Ctrl+C           | 아니오    | None(`^C`)     |
/// | Ctrl    | Ctrl+Insert      | 예        | `Copy`         |
/// | Ctrl    | Ctrl+V           | (무관)    | `Paste`        |
/// | Ctrl    | Ctrl+Shift+V     | (무관)    | `Paste`        |
/// | Ctrl    | Shift+Insert     | (무관)    | `Paste`        |
/// | Ctrl    | Ctrl+Shift+C     | (무관)    | None           |
/// | Command | Cmd+C            | 예        | `Copy`         |
/// | Command | Cmd+C            | 아니오    | None           |
/// | Command | Cmd+V            | (무관)    | `Paste`        |
/// | Command | Ctrl+C·Ctrl+V    | (무관)    | None(터미널로) |
pub fn clipboard_key(
    input: &KeyInput<'_>,
    has_selection: bool,
    scheme: ShortcutScheme,
) -> Option<ClipboardKey> {
    let shift_insert = input.key == "insert" && input.shift && !input.control && !input.alt && !input.command;
    let plain_primary = scheme.primary(input) && !input.shift && !input.alt;
    let mut result = match (scheme, input.key) {
        (ShortcutScheme::Ctrl, "c" | "insert") if plain_primary && has_selection => Some(ClipboardKey::Copy),
        (ShortcutScheme::Ctrl, "v") if scheme.primary(input) && !input.alt => Some(ClipboardKey::Paste),
        (ShortcutScheme::Command, "c") if plain_primary && has_selection => Some(ClipboardKey::Copy),
        (ShortcutScheme::Command, "v") if plain_primary => Some(ClipboardKey::Paste),
        _ => None,
    };
    if shift_insert {
        result = Some(ClipboardKey::Paste);
    }
    result
}

/// 붙여넣을 글자가 터미널에 나갈 바이트. 줄바꿈(`\n`·`\r\n`)은 Enter(`\r`) 하나로 바꾼다(xterm.js와 같다).
/// 터미널 프로그램이 붙여넣기 감싸기를 켰으면 바꾼 글자를 `ESC[200~ … ESC[201~`로 감싼다.
///
/// Examples
/// --------
/// | 글자      | 감싸기 | 결과                          |
/// |-----------|--------|-------------------------------|
/// | `a\nb`    | 끔     | `a\rb`                        |
/// | `a\r\nb`  | 끔     | `a\rb`                        |
/// | `x\ny`    | 켬     | `ESC[200~x\ryESC[201~`        |
pub fn paste_bytes(
    text: &str,
    bracketed: bool,
) -> Vec<u8> {
    let mut out = Vec::new();
    if bracketed {
        out.extend_from_slice(b"\x1b[200~");
    }
    out.extend_from_slice(text.replace("\r\n", "\r").replace('\n', "\r").as_bytes());
    if bracketed {
        out.extend_from_slice(b"\x1b[201~");
    }
    out
}

/// 마우스 버튼을 뗐을 때 클립보드에 자동으로 복사할 글자(copy on selection). 설정이 켜져 있고(`enabled`), 방금까지 끌어 고르는 중이었고(`was_selecting`),
/// 고른 글자가 있을 때만 있다. 그냥 클릭(고른 글자 없음)이나 이미 끝난 선택 위의 버튼 뗌은 복사하지 않아 한 번 고른 선택은 한 번만 복사된다.
///
/// Examples
/// --------
/// | 설정 | 끌던 중 | 고른 글자 | 결과         |
/// |------|---------|-----------|--------------|
/// | 켬   | 예      | `abc`     | `abc`        |
/// | 켬   | 예      | (없음)    | None         |
/// | 켬   | 아니오  | `abc`     | None         |
/// | 끔   | 예      | `abc`     | None         |
pub fn copy_on_selection_text(
    enabled: bool,
    was_selecting: bool,
    selected: Option<String>,
) -> Option<String> {
    selected.filter(|text| enabled && was_selecting && !text.is_empty())
}

/// 클립보드에 글자를 복사했다고 상태 줄에 잠깐 보일 안내 문장. 복사는 화면에 아무 변화가 없어, 안내가 없으면 사용자가 복사됐는지 알 수 없다.
/// 개수는 바이트가 아니라 글자(유니코드 스칼라 값) 수이고, 1글자일 때만 단수형이다.
///
/// Examples
/// --------
/// | 복사한 글자 | 결과                    |
/// |-------------|-------------------------|
/// | `a`         | `Copied 1 character`    |
/// | `abc`       | `Copied 3 characters`   |
/// | `한글`      | `Copied 2 characters`   |
pub fn copied_notice_text(copied: &str) -> String {
    let n_characters = copied.chars().count();
    match n_characters {
        1 => "Copied 1 character".to_string(),
        _ => format!("Copied {n_characters} characters"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> KeyInput<'_> {
        KeyInput { key: name, key_char: None, control: false, shift: false, alt: false, command: false }
    }

    #[test]
    fn test_clipboard_keys_follow_the_old_app_ctrl_c_copies_only_with_a_selection_and_ctrl_v_pastes() {
        let ctrl =
            |name, shift| KeyInput { key: name, key_char: None, control: true, shift, alt: false, command: false };
        assert_eq!(clipboard_key(&ctrl("c", false), true, ShortcutScheme::Ctrl), Some(ClipboardKey::Copy));
        assert_eq!(
            clipboard_key(&ctrl("c", false), false, ShortcutScheme::Ctrl),
            None,
            "without a selection Ctrl+C is the shell's ^C"
        );
        assert_eq!(clipboard_key(&ctrl("insert", false), true, ShortcutScheme::Ctrl), Some(ClipboardKey::Copy));
        assert_eq!(clipboard_key(&ctrl("insert", false), false, ShortcutScheme::Ctrl), None);
        for has_selection in [true, false] {
            assert_eq!(
                clipboard_key(&ctrl("v", false), has_selection, ShortcutScheme::Ctrl),
                Some(ClipboardKey::Paste)
            );
            assert_eq!(clipboard_key(&ctrl("v", true), has_selection, ShortcutScheme::Ctrl), Some(ClipboardKey::Paste));
            let shift_insert =
                KeyInput { key: "insert", key_char: None, control: false, shift: true, alt: false, command: false };
            assert_eq!(clipboard_key(&shift_insert, has_selection, ShortcutScheme::Ctrl), Some(ClipboardKey::Paste));
            // Ctrl+Shift+C는 분할 키라 클립보드 키가 아니다.
            assert_eq!(clipboard_key(&ctrl("c", true), has_selection, ShortcutScheme::Ctrl), None);
            assert_eq!(clipboard_key(&key("c"), has_selection, ShortcutScheme::Ctrl), None);
            assert_eq!(clipboard_key(&key("v"), has_selection, ShortcutScheme::Ctrl), None);
        }
    }

    #[test]
    fn test_clipboard_keys_on_macos_are_cmd_c_and_cmd_v_and_ctrl_c_stays_with_the_shell() {
        let command = |name| KeyInput { command: true, ..key(name) };
        let ctrl = |name| KeyInput { control: true, ..key(name) };
        let scheme = ShortcutScheme::Command;
        assert_eq!(clipboard_key(&command("c"), true, scheme), Some(ClipboardKey::Copy));
        assert_eq!(clipboard_key(&command("c"), false, scheme), None, "without a selection Cmd+C does nothing");
        for has_selection in [true, false] {
            assert_eq!(clipboard_key(&command("v"), has_selection, scheme), Some(ClipboardKey::Paste));
            assert_eq!(clipboard_key(&ctrl("c"), has_selection, scheme), None, "Ctrl+C is the shell's ^C");
            assert_eq!(clipboard_key(&ctrl("v"), has_selection, scheme), None);
            assert_eq!(clipboard_key(&ctrl("insert"), has_selection, scheme), None);
            assert_eq!(clipboard_key(&KeyInput { shift: true, ..command("c") }, has_selection, scheme), None);
            let shift_insert = KeyInput { shift: true, ..key("insert") };
            assert_eq!(clipboard_key(&shift_insert, has_selection, scheme), Some(ClipboardKey::Paste));
        }
        // Windows·Linux 체계에서 Cmd(Win) 키는 복사·붙여넣기 키가 아니다.
        assert_eq!(clipboard_key(&command("v"), true, ShortcutScheme::Ctrl), None);
    }

    fn bytes(
        input: &KeyInput<'_>,
        app_cursor: bool,
    ) -> Option<Vec<u8>> {
        encode_key(input, app_cursor)
    }

    #[test]
    fn test_named_keys() {
        assert_eq!(bytes(&key("enter"), false), Some(b"\r".to_vec()));
        assert_eq!(bytes(&key("backspace"), false), Some(vec![0x7f]));
        assert_eq!(bytes(&key("escape"), false), Some(vec![0x1b]));
        assert_eq!(bytes(&key("tab"), false), Some(b"\t".to_vec()));
        assert_eq!(bytes(&KeyInput { shift: true, ..key("tab") }, false), Some(b"\x1b[Z".to_vec()));
        assert_eq!(bytes(&key("delete"), false), Some(b"\x1b[3~".to_vec()));
        assert_eq!(bytes(&key("pageup"), false), Some(b"\x1b[5~".to_vec()));
    }

    #[test]
    fn test_arrows_follow_application_cursor_mode() {
        assert_eq!(bytes(&key("up"), false), Some(b"\x1b[A".to_vec()));
        assert_eq!(bytes(&key("up"), true), Some(b"\x1bOA".to_vec()));
        assert_eq!(bytes(&key("home"), true), Some(b"\x1bOH".to_vec()));
    }

    #[test]
    fn test_control_letters_and_space() {
        assert_eq!(bytes(&KeyInput { control: true, ..key("c") }, false), Some(vec![0x03]));
        assert_eq!(bytes(&KeyInput { control: true, ..key("a") }, false), Some(vec![0x01]));
        assert_eq!(bytes(&KeyInput { control: true, ..key("space") }, false), Some(vec![0]));
    }

    #[test]
    fn test_control_digits_and_symbols_follow_xterm() {
        for (name, byte) in [
            ("2", 0x00),
            ("@", 0x00),
            ("3", 0x1b),
            ("4", 0x1c),
            ("5", 0x1d),
            ("6", 0x1e),
            ("7", 0x1f),
            ("-", 0x1f),
            ("8", 0x7f),
            ("?", 0x7f),
        ] {
            let input = KeyInput { control: true, ..key(name) };
            assert_eq!(bytes(&input, false), Some(vec![byte]), "ctrl+{name}");
        }
        let alt = KeyInput { control: true, alt: true, ..key("3") };
        assert_eq!(bytes(&alt, false), Some(vec![0x1b, 0x1b]));
        // Ctrl 없이 누른 숫자는 제어 바이트가 아니다.
        assert_eq!(bytes(&key("5"), false), None);
    }

    #[test]
    fn test_control_punctuation_gives_control_bytes() {
        // Ctrl+[ \\ ] ^ _ 와 Ctrl+/ 는 글자가 아니라 0x1b~0x1f 제어 바이트로 나간다.
        for (name, byte) in [("[", 0x1b), ("\\", 0x1c), ("]", 0x1d), ("^", 0x1e), ("_", 0x1f), ("/", 0x1f)] {
            let input = KeyInput { control: true, key_char: Some(name), ..key(name) };
            assert_eq!(bytes(&input, false), Some(vec![byte]), "ctrl+{name}");
        }
    }

    #[test]
    fn test_alt_with_named_keys_gets_escape_prefix() {
        let alt = |name| KeyInput { alt: true, ..key(name) };
        assert_eq!(bytes(&alt("backspace"), false), Some(b"\x1b\x7f".to_vec()));
        assert_eq!(bytes(&alt("enter"), false), Some(b"\x1b\r".to_vec()));
        assert_eq!(bytes(&alt("escape"), false), Some(b"\x1b\x1b".to_vec()));
        // 방향키·편집 키는 xterm 방식으로 수정 키 번호(Alt = 3)를 넣는다.
        assert_eq!(bytes(&alt("left"), false), Some(b"\x1b[1;3D".to_vec()));
        assert_eq!(bytes(&alt("left"), true), Some(b"\x1b[1;3D".to_vec()));
        assert_eq!(bytes(&alt("delete"), false), Some(b"\x1b[3;3~".to_vec()));
        assert_eq!(bytes(&alt("pageup"), false), Some(b"\x1b[5;3~".to_vec()));
    }

    #[test]
    fn test_alt_with_control_letter_gets_escape_prefix() {
        let input = KeyInput { alt: true, control: true, ..key("c") };
        assert_eq!(bytes(&input, false), Some(vec![0x1b, 0x03]));
    }

    #[test]
    fn test_text_and_alt_prefix() {
        let plain = KeyInput { key_char: Some("가"), ..key("g") };
        assert_eq!(bytes(&plain, false), Some("가".as_bytes().to_vec()));
        let alt = KeyInput { alt: true, key_char: Some("x"), ..key("x") };
        assert_eq!(bytes(&alt, false), Some(b"\x1bx".to_vec()));
    }

    #[test]
    fn test_unmapped_key_without_text_is_none() {
        assert_eq!(bytes(&key("f13"), false), None);
        assert_eq!(bytes(&KeyInput { shift: true, ..key("shift") }, false), None);
    }

    #[test]
    fn test_paste_bytes_turns_every_line_break_into_one_enter_like_xterm_js() {
        // 붙여넣은 글자의 줄바꿈은 터미널에서 Enter(\r)여야 셸이 명령으로 받는다. \r\n은 하나의 Enter다.
        assert_eq!(paste_bytes("a\nb", false), b"a\rb".to_vec());
        assert_eq!(paste_bytes("a\r\nb", false), b"a\rb".to_vec());
        assert_eq!(paste_bytes("a\n\nb\r\n", false), b"a\r\rb\r".to_vec());
        assert_eq!(paste_bytes("a\rb", false), b"a\rb".to_vec(), "a lone CR is already an Enter");
        // 감싸기 모드에서도 안쪽 줄바꿈을 바꾼 뒤 감싼다.
        assert_eq!(paste_bytes("x\r\ny\nz", true), b"\x1b[200~x\ry\rz\x1b[201~".to_vec());
    }

    #[test]
    fn test_paste_bytes_brackets_only_when_requested() {
        assert_eq!(paste_bytes("a", false), b"a".to_vec());
        assert_eq!(paste_bytes("a", true), b"\x1b[200~a\x1b[201~".to_vec());
    }

    #[test]
    fn test_c_d71_copy_on_selection_writes_once_when_the_setting_is_on() {
        let selected = || Some("abc".to_string());
        assert_eq!(copy_on_selection_text(true, true, selected()), Some("abc".to_string()));
        // 설정이 꺼져 있으면 복사하지 않는다.
        assert_eq!(copy_on_selection_text(false, true, selected()), None);
        // 끌어 고르던 중이 아니면(이미 끝난 선택 위에서 버튼을 뗐거나 다른 곳을 눌렀다 뗌) 복사하지 않아 한 번만 복사된다.
        assert_eq!(copy_on_selection_text(true, false, selected()), None);
        // 그냥 클릭은 고른 글자가 없다.
        assert_eq!(copy_on_selection_text(true, true, None), None);
        assert_eq!(copy_on_selection_text(true, true, Some(String::new())), None);
    }

    #[test]
    fn test_copied_notice_is_singular_for_one_character_and_plural_otherwise() {
        assert_eq!(copied_notice_text("a"), "Copied 1 character");
        assert_eq!(copied_notice_text("abc"), "Copied 3 characters");
    }

    #[test]
    fn test_copied_notice_counts_characters_not_bytes() {
        // "한글"은 6바이트지만 2글자다. 1글자짜리 다바이트 글자도 단수형이다.
        assert_eq!(copied_notice_text("한글"), "Copied 2 characters");
        assert_eq!(copied_notice_text("한"), "Copied 1 character");
    }

    #[test]
    fn test_c_d70_function_keys_are_sent_as_xterm_sequences_so_f2_reaches_the_shell() {
        let table = [
            ("f1", false, "\x1bOP"),
            ("f2", false, "\x1bOQ"),
            ("f4", false, "\x1bOS"),
            ("f5", false, "\x1b[15~"),
            ("f10", false, "\x1b[21~"),
            ("f12", false, "\x1b[24~"),
            ("f2", true, "\x1b[1;3Q"),
            ("f6", true, "\x1b[17;3~"),
        ];
        for (name, alt, expected) in table {
            assert_eq!(
                bytes(&KeyInput { alt, ..key(name) }, false),
                Some(expected.as_bytes().to_vec()),
                "{name} alt={alt}"
            );
        }
        assert_eq!(bytes(&key("f0"), false), None);
        assert_eq!(bytes(&key("f13"), false), None);
        assert_eq!(bytes(&key("fn"), false), None);
    }
}
