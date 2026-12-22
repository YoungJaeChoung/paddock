//! 사용자가 고르는 단축키 하나: 설정 글자 해석, 화면 글자, 키 누름과의 일치, 받을 수 없는 키 검사.
//!
//! 설정 글자는 `ctrl+tab`처럼 보조 키(`ctrl`·`alt`·`shift`·`cmd`)와 키 하나를 `+`로 잇는다. 키 이름은 창 도구가 주는 값(`tab`, `j`, `f5`)이다.
use crate::app_shortcut::{app_shortcut, file_shortcut, preview_shortcut};
use crate::key_encoding::{KeyInput, ShortcutScheme, clipboard_key};
use crate::terminal_action::terminal_action;

/// 글자 하나가 아닌 키 중 단축키로 읽는 이름과 화면 글자.
const NAMED_KEYS: [(&str, &str); 27] = [
    ("tab", "Tab"),
    ("enter", "Enter"),
    ("escape", "Escape"),
    ("space", "Space"),
    ("backspace", "Backspace"),
    ("delete", "Delete"),
    ("insert", "Insert"),
    ("home", "Home"),
    ("end", "End"),
    ("pageup", "PageUp"),
    ("pagedown", "PageDown"),
    ("up", "Up"),
    ("down", "Down"),
    ("left", "Left"),
    ("right", "Right"),
    ("f1", "F1"),
    ("f2", "F2"),
    ("f3", "F3"),
    ("f4", "F4"),
    ("f5", "F5"),
    ("f6", "F6"),
    ("f7", "F7"),
    ("f8", "F8"),
    ("f9", "F9"),
    ("f10", "F10"),
    ("f11", "F11"),
    ("f12", "F12"),
];

/// 보조 키를 누를 때 창 도구가 키 이름으로 줄 수 있는 글자.
const MODIFIER_NAMES: [&str; 8] = ["ctrl", "control", "alt", "shift", "cmd", "platform", "win", "function"];

/// 다른 쓰임이 있어 받지 않는 키 목록. 조합 목록은 `to_setting`이 만드는 글자로 적는다.
struct Reserved;

impl Reserved {
    /// Ctrl만 함께 눌러 터미널의 프로그램이 받아야 하는 키: 중단(c)·입력 끝(d)·멈춤(z)·줄 바꿈(j·m)·Tab(i)·Escape(`[`).
    const TERMINAL_CONTROL_KEYS: [&'static str; 7] = ["c", "d", "z", "j", "m", "i", "["];
    /// macOS에서 터미널의 줄 편집(줄 처음·끝·앞부분 지우기·단어 이동)으로 보내는 키.
    const MAC_LINE_EDITING: [&'static str; 5] = ["cmd+left", "cmd+right", "cmd+backspace", "alt+left", "alt+right"];
    /// macOS 앱 메뉴의 키: 끝내기·숨기기·최소화·다른 앱 숨기기.
    const MAC_APP_MENU: [&'static str; 4] = ["cmd+q", "cmd+h", "cmd+m", "alt+cmd+h"];
    /// Windows·Linux에서 편집기가 쓰는 키: 선택·복사·붙여넣기·찾기·바꾸기·되돌리기, 커서 이동·지우기·들여쓰기·커서 늘리기,
    /// Use another AI 창의 보내기(`ctrl+enter`). Ctrl·Alt가 없는 키는 `NoModifier`로 먼저 걸리므로 적지 않는다.
    const EDITOR: [&'static str; 28] = [
        "ctrl+a",
        "ctrl+c",
        "ctrl+v",
        "ctrl+x",
        "ctrl+z",
        "ctrl+y",
        "ctrl+f",
        "ctrl+h",
        "ctrl+.",
        "ctrl+enter",
        "ctrl+backspace",
        "ctrl+delete",
        "ctrl+[",
        "ctrl+]",
        "ctrl+left",
        "ctrl+right",
        "ctrl+home",
        "ctrl+end",
        "ctrl+shift+left",
        "ctrl+shift+right",
        "ctrl+shift+home",
        "ctrl+shift+end",
        "alt+shift+left",
        "alt+shift+right",
        "alt+shift+up",
        "alt+shift+down",
        "ctrl+alt+up",
        "ctrl+alt+down",
    ];
    /// macOS에서 편집기가 쓰는 키. 쓰임은 `EDITOR`와 같고, 폴더 검색(`shift+cmd+f`)과 찾아 바꾸기(`alt+cmd+f`)는 앱이 편집기에 건 키다.
    const MAC_EDITOR: [&'static str; 37] = [
        "cmd+a",
        "cmd+c",
        "cmd+v",
        "cmd+x",
        "cmd+z",
        "shift+cmd+z",
        "cmd+f",
        "shift+cmd+f",
        "alt+cmd+f",
        "cmd+.",
        "cmd+enter",
        "cmd+backspace",
        "cmd+delete",
        "ctrl+backspace",
        "alt+backspace",
        "alt+delete",
        "cmd+[",
        "cmd+]",
        "ctrl+a",
        "ctrl+e",
        "cmd+left",
        "cmd+right",
        "alt+left",
        "alt+right",
        "cmd+up",
        "cmd+down",
        "shift+cmd+up",
        "shift+cmd+down",
        "shift+cmd+left",
        "shift+cmd+right",
        "ctrl+shift+a",
        "ctrl+shift+e",
        "alt+shift+left",
        "alt+shift+right",
        "alt+cmd+up",
        "alt+cmd+down",
        "ctrl+cmd+space",
    ];
    /// Windows·Linux의 창 관리자가 가져가는 키.
    const SYSTEM: [&'static str; 4] = ["alt+f4", "alt+tab", "alt+space", "ctrl+escape"];
}

/// 단축키 하나(보조 키 조합과 키 이름).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyChord {
    key: String,
    control: bool,
    alt: bool,
    shift: bool,
    command: bool,
}

/// 단축키로 받을 수 없는 이유.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordError {
    /// 설정 글자를 읽을 수 없다.
    Unreadable,
    /// 보조 키만 눌렀다.
    ModifierOnly,
    /// Ctrl·Alt·Cmd가 없고 F1~F12도 아니다.
    NoModifier,
    /// Windows·Linux의 Win 키 조합과 창 관리자의 키(Alt+F4 등)는 시스템 몫이다.
    SystemKey,
    /// 터미널의 프로그램에 꼭 필요한 키다.
    TerminalKey,
    /// 이미 Paddock이 쓰는 키다.
    InUse,
}

impl ChordError {
    /// 화면에 보일 짧은 이유.
    pub fn message(self) -> &'static str {
        match self {
            Self::Unreadable => "This key is not recognized",
            Self::ModifierOnly => "Press another key with it",
            Self::NoModifier => "Add Ctrl, Alt or Cmd",
            Self::SystemKey => "The system uses this key",
            Self::TerminalKey => "The terminal needs this key",
            Self::InUse => "Paddock already uses this key",
        }
    }
}

impl Default for KeyChord {
    /// 기다리는 터미널로 가는 기본 단축키 `ctrl+tab`.
    fn default() -> Self {
        Self { key: "tab".to_string(), control: true, alt: false, shift: false, command: false }
    }
}

impl KeyChord {
    /// 설정 글자를 읽는다. 대소문자·공백·순서는 따지지 않는다. 받아도 되는 키인지는 `check`가 따로 본다.
    ///
    /// Examples
    /// --------
    /// | 글자                     | 결과                |
    /// |--------------------------|---------------------|
    /// | `ctrl+tab`·`Tab + CTRL`  | `ctrl+tab`          |
    /// | `ctrl++`                 | Ctrl과 `+` 키       |
    /// | `ctrl+shift`             | `ModifierOnly`      |
    /// | 빈 글자·`ctrl+a+b`·`hyper+a` | `Unreadable`    |
    pub fn parse(text: &str) -> Result<Self, ChordError> {
        let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
        // `+` 키 자체는 구분 글자와 겹쳐, 끝의 `++`(또는 `+` 하나)로 먼저 떼어 낸다.
        let (rest, mut key) = match compact.strip_suffix('+') {
            Some(rest) if rest.is_empty() || rest.ends_with('+') => (rest.strip_suffix('+').unwrap_or(rest), Some("+")),
            _ => (compact.as_str(), None),
        };
        let mut chord = Self { key: String::new(), control: false, alt: false, shift: false, command: false };
        let mut is_readable = true;
        for part in rest.split('+').filter(|_| !rest.is_empty()) {
            match part {
                "ctrl" => chord.control = true,
                "alt" => chord.alt = true,
                "shift" => chord.shift = true,
                "cmd" => chord.command = true,
                _ if key.is_none() && is_key_name(part) => key = Some(part),
                _ => is_readable = false,
            }
        }
        let has_modifier = chord.control || chord.alt || chord.shift || chord.command;
        match key {
            Some(key) if is_readable => Ok(Self { key: key.to_string(), ..chord }),
            None if is_readable && has_modifier => Err(ChordError::ModifierOnly),
            _ => Err(ChordError::Unreadable),
        }
    }

    /// 사용자가 직접 누른 키를 단축키로 옮긴다. 보조 키만 눌렸거나 읽을 수 없는 키면 오류다.
    pub fn from_input(input: &KeyInput<'_>) -> Result<Self, ChordError> {
        let key = input.key.to_lowercase();
        if MODIFIER_NAMES.contains(&key.as_str()) {
            Err(ChordError::ModifierOnly)
        } else if is_key_name(&key) {
            let KeyInput { control, alt, shift, command, .. } = *input;
            Ok(Self { key, control, alt, shift, command })
        } else {
            Err(ChordError::Unreadable)
        }
    }

    /// 이 체계에서 단축키로 받아도 되는지. 받을 수 없으면 이유를 돌려준다.
    ///
    /// Examples
    /// --------
    /// | 키              | 체계    | 결과          |
    /// |-----------------|---------|---------------|
    /// | `ctrl+tab`·`f5` | 둘 다   | 받음          |
    /// | `j`·`shift+j`   | 둘 다   | `NoModifier`  |
    /// | `cmd+j`         | Ctrl    | `SystemKey`   |
    /// | `ctrl+c`        | 둘 다   | `TerminalKey` |
    /// | `ctrl+b`        | Ctrl    | `InUse`       |
    /// | `ctrl+b`        | Command | 받음          |
    /// | `alt+tab`       | Ctrl    | `SystemKey`   |
    /// | `ctrl+f`        | Ctrl    | `InUse`       |
    /// | `cmd+left`      | Command | `TerminalKey` |
    /// | `cmd+q`         | Command | `InUse`       |
    pub fn check(
        &self,
        scheme: ShortcutScheme,
    ) -> Result<(), ChordError> {
        let input = self.input();
        let is_function_key = self.key.len() > 1 && self.key.strip_prefix('f').is_some_and(|n| n.parse::<u8>().is_ok());
        let setting = self.to_setting();
        let is_listed = |list: &[&str]| list.contains(&setting.as_str());
        let is_mac = scheme == ShortcutScheme::Command;
        let is_terminal_key = (self.control
            && !self.alt
            && !self.shift
            && !self.command
            && Reserved::TERMINAL_CONTROL_KEYS.contains(&self.key.as_str()))
            || (is_mac && is_listed(&Reserved::MAC_LINE_EDITING));
        let is_system_key = !scheme.accepts_command_key(self.command) || (!is_mac && is_listed(&Reserved::SYSTEM));
        // Paddock이 쓰는 키는 목록을 따로 두지 않고, 실제로 키를 판정하는 함수에 물어본다.
        let is_in_use = app_shortcut(&input, scheme).is_some()
            || file_shortcut(&input, scheme).is_some()
            || preview_shortcut(&input, scheme).is_some()
            || terminal_action(&input, false, scheme).is_some()
            || clipboard_key(&input, true, scheme).is_some()
            // 메뉴와 편집기의 키는 판정 함수가 창 도구 쪽에 있어 목록으로 적는다.
            || (is_mac && is_listed(&Reserved::MAC_APP_MENU))
            || is_listed(if is_mac { &Reserved::MAC_EDITOR } else { &Reserved::EDITOR });
        if !(self.control || self.alt || self.command || is_function_key) {
            Err(ChordError::NoModifier)
        } else if is_system_key {
            Err(ChordError::SystemKey)
        } else if is_terminal_key {
            Err(ChordError::TerminalKey)
        } else if is_in_use {
            Err(ChordError::InUse)
        } else {
            Ok(())
        }
    }

    /// 키보드로 이 조합을 눌렀을 때 같은 키 이름이 오는지. 설정 파일에 손으로 쓴 값을 거를 때 쓴다.
    ///
    /// Shift를 누른 숫자·기호 키를 바뀐 글자로 주는 운영체제(Windows·macOS)는 Ctrl+Shift+2를 `ctrl+@`로 알려,
    /// `ctrl+shift+2`는 영영 눌리지 않는다. `shift_changes_symbols`가 그런 운영체제인지다.
    ///
    /// Examples
    /// --------
    /// | 키                   | shift_changes_symbols | 결과    |
    /// |----------------------|-----------------------|---------|
    /// | `ctrl+shift+2`       | true                  | `false` |
    /// | `ctrl+shift+2`       | false                 | `true`  |
    /// | `ctrl+shift+j`·`ctrl+@` | true              | `true`  |
    pub fn is_pressable(
        &self,
        shift_changes_symbols: bool,
    ) -> bool {
        let mut chars = self.key.chars();
        let is_symbol = chars.next().is_some_and(|c| !c.is_alphabetic()) && chars.next().is_none();
        !(shift_changes_symbols && self.shift && is_symbol)
    }

    /// 키 누름이 이 단축키인지. 보조 키 조합까지 정확히 같아야 한다.
    pub fn matches(
        &self,
        input: &KeyInput<'_>,
    ) -> bool {
        input.key.eq_ignore_ascii_case(&self.key)
            && (input.control, input.alt, input.shift, input.command)
                == (self.control, self.alt, self.shift, self.command)
    }

    /// 설정 파일에 쓰는 정규 글자. 보조 키는 `ctrl`·`alt`·`shift`·`cmd` 순서다.
    pub fn to_setting(&self) -> String {
        let mut text = String::new();
        for (is_held, name) in
            [(self.control, "ctrl+"), (self.alt, "alt+"), (self.shift, "shift+"), (self.command, "cmd+")]
        {
            if is_held {
                text.push_str(name);
            }
        }
        text.push_str(&self.key);
        text
    }

    /// 화면에 보이는 글자.
    ///
    /// Examples
    /// --------
    /// | 키            | Ctrl 체계      | Command 체계 |
    /// |---------------|----------------|--------------|
    /// | `ctrl+tab`    | `Ctrl+Tab`     | `⌃Tab`       |
    /// | `shift+cmd+j` | `Shift+Win+J`  | `⇧⌘J`        |
    pub fn label(
        &self,
        scheme: ShortcutScheme,
    ) -> String {
        let names = match scheme {
            ShortcutScheme::Ctrl => ["Ctrl+", "Alt+", "Shift+", "Win+"],
            ShortcutScheme::Command => ["\u{2303}", "\u{2325}", "\u{21e7}", "\u{2318}"],
        };
        let mut text = String::new();
        for (is_held, name) in [self.control, self.alt, self.shift, self.command].into_iter().zip(names) {
            if is_held {
                text.push_str(name);
            }
        }
        match NAMED_KEYS.iter().find(|(key, _)| *key == self.key) {
            Some((_, label)) => text.push_str(label),
            None => text.push_str(&self.key.to_uppercase()),
        }
        text
    }

    /// 이 단축키를 누른 것과 같은 키 누름. 다른 단축키 판정 함수에 물어볼 때 쓴다.
    fn input(&self) -> KeyInput<'_> {
        KeyInput {
            key: &self.key,
            key_char: None,
            control: self.control,
            shift: self.shift,
            alt: self.alt,
            command: self.command,
        }
    }
}

/// 단축키의 키로 읽을 수 있는 이름인지: 보이는 글자 하나이거나 `NAMED_KEYS`의 이름.
fn is_key_name(name: &str) -> bool {
    let mut chars = name.chars();
    let is_single = chars.next().is_some_and(|c| !c.is_control() && !c.is_whitespace()) && chars.next().is_none();
    is_single || NAMED_KEYS.iter().any(|(key, _)| *key == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: ShortcutScheme = ShortcutScheme::Ctrl;
    const MAC: ShortcutScheme = ShortcutScheme::Command;

    fn chord(text: &str) -> KeyChord {
        KeyChord::parse(text).unwrap()
    }

    fn refusal(
        text: &str,
        scheme: ShortcutScheme,
    ) -> Option<ChordError> {
        chord(text).check(scheme).err()
    }

    #[test]
    fn test_parsing_ignores_case_spaces_and_order_and_writes_one_form() {
        for text in ["ctrl+tab", "Ctrl + Tab", "TAB+CTRL"] {
            assert_eq!(chord(text), KeyChord::default(), "{text}");
        }
        assert_eq!(chord("cmd+shift+alt+ctrl+J").to_setting(), "ctrl+alt+shift+cmd+j");
        assert_eq!(chord("ctrl++").to_setting(), "ctrl++");
        assert_eq!(chord("+").to_setting(), "+");
        for text in ["", "ctrl+a+b", "hyper+a", "ctrl+f13", "ctrl+", "ctrl++a"] {
            assert_eq!(KeyChord::parse(text), Err(ChordError::Unreadable), "{text:?}");
        }
        assert_eq!(KeyChord::parse("ctrl+shift"), Err(ChordError::ModifierOnly));
    }

    #[test]
    fn test_labels_follow_the_shortcut_scheme() {
        assert_eq!(chord("ctrl+tab").label(CTRL), "Ctrl+Tab");
        assert_eq!(chord("ctrl+tab").label(MAC), "\u{2303}Tab");
        assert_eq!(chord("cmd+j").label(MAC), "\u{2318}J");
        assert_eq!(chord("ctrl+alt+shift+pageup").label(CTRL), "Ctrl+Alt+Shift+PageUp");
    }

    #[test]
    fn test_matching_needs_the_same_key_and_exactly_the_same_modifiers() {
        let tab = KeyInput { key: "tab", control: true, ..Default::default() };
        assert!(KeyChord::default().matches(&tab));
        assert!(!KeyChord::default().matches(&KeyInput { shift: true, ..tab }));
        assert!(!KeyChord::default().matches(&KeyInput { control: false, ..tab }));
        assert_eq!(KeyChord::from_input(&tab), Ok(KeyChord::default()));
        assert_eq!(KeyChord::from_input(&KeyInput { key: "shift", ..tab }), Err(ChordError::ModifierOnly));
    }

    #[test]
    fn test_the_default_is_accepted_under_every_scheme() {
        assert_eq!(KeyChord::default().check(CTRL), Ok(()));
        assert_eq!(KeyChord::default().check(MAC), Ok(()));
    }

    #[test]
    fn test_keys_without_a_modifier_are_refused_except_function_keys() {
        for scheme in [CTRL, MAC] {
            for text in ["j", "shift+j", "tab", "f"] {
                assert_eq!(refusal(text, scheme), Some(ChordError::NoModifier), "{text}");
            }
            assert_eq!(refusal("f5", scheme), None);
        }
        assert_eq!(refusal("cmd+j", CTRL), Some(ChordError::SystemKey));
        assert_eq!(refusal("cmd+j", MAC), None);
    }

    #[test]
    fn test_keys_paddock_or_the_terminal_needs_are_refused() {
        for scheme in [CTRL, MAC] {
            for key in ["c", "d", "z", "j", "m", "i", "["] {
                assert_eq!(refusal(&format!("ctrl+{key}"), scheme), Some(ChordError::TerminalKey), "{key}");
            }
        }
        // 앱·파일·PDF·터미널 조작·클립보드 키 판정이 각각 막는 예.
        for text in ["ctrl+b", "ctrl+s", "alt+z", "ctrl+0", "ctrl+shift+a", "ctrl+v", "ctrl+insert"] {
            assert_eq!(refusal(text, CTRL), Some(ChordError::InUse), "{text}");
        }
        for text in ["cmd+t", "cmd+s", "cmd+0", "cmd+a", "cmd+v"] {
            assert_eq!(refusal(text, MAC), Some(ChordError::InUse), "{text}");
        }
        assert_eq!(refusal("ctrl+b", MAC), None);
    }

    #[test]
    fn test_menu_line_editing_editor_and_system_keys_are_refused() {
        for text in ["cmd+q", "cmd+h", "cmd+m", "cmd+alt+h"] {
            assert_eq!(refusal(text, MAC), Some(ChordError::InUse), "{text}");
        }
        for text in ["cmd+left", "cmd+right", "cmd+backspace", "alt+left", "alt+right"] {
            assert_eq!(refusal(text, MAC), Some(ChordError::TerminalKey), "{text}");
        }
        for text in ["ctrl+a", "ctrl+f", "ctrl+h", "ctrl+x", "ctrl+y"] {
            assert_eq!(refusal(text, CTRL), Some(ChordError::InUse), "{text}");
        }
        for text in ["alt+f4", "alt+tab", "alt+space", "ctrl+escape"] {
            assert_eq!(refusal(text, CTRL), Some(ChordError::SystemKey), "{text}");
        }
    }

    #[test]
    fn test_every_key_bound_by_the_editor_part_and_the_app_is_refused() {
        // 편집기 입력 부품과 앱이 키 연결로 쥔 키 가운데 Ctrl·Alt·Cmd가 든 것. 셋 다 없는 키는 `NoModifier`로 걸린다.
        let ctrl = [
            "ctrl+backspace",
            "ctrl+delete",
            "ctrl+enter",
            "ctrl+]",
            "ctrl+[",
            "alt+shift+left",
            "alt+shift+right",
            "alt+shift+up",
            "alt+shift+down",
            "ctrl+alt+up",
            "ctrl+alt+down",
            "ctrl+home",
            "ctrl+end",
            "ctrl+shift+home",
            "ctrl+shift+end",
            "ctrl+shift+left",
            "ctrl+shift+right",
            "ctrl+left",
            "ctrl+right",
            "ctrl+a",
            "ctrl+c",
            "ctrl+x",
            "ctrl+v",
            "ctrl+z",
            "ctrl+y",
            "ctrl+.",
            "ctrl+f",
            "ctrl+h",
        ];
        let mac = [
            "ctrl+backspace",
            "cmd+backspace",
            "cmd+delete",
            "alt+backspace",
            "alt+delete",
            "cmd+enter",
            "cmd+]",
            "cmd+[",
            "alt+cmd+up",
            "alt+cmd+down",
            "alt+shift+left",
            "alt+shift+right",
            "ctrl+shift+a",
            "ctrl+shift+e",
            "shift+cmd+left",
            "shift+cmd+right",
            "ctrl+cmd+space",
            "cmd+a",
            "cmd+c",
            "cmd+x",
            "cmd+v",
            "ctrl+a",
            "ctrl+e",
            "cmd+left",
            "cmd+right",
            "cmd+z",
            "shift+cmd+z",
            "cmd+up",
            "cmd+down",
            "alt+left",
            "alt+right",
            "shift+cmd+up",
            "shift+cmd+down",
            "cmd+.",
            "cmd+f",
            "shift+cmd+f",
            "alt+cmd+f",
        ];
        for (scheme, keys) in [(CTRL, &ctrl[..]), (MAC, &mac[..])] {
            let accepted: Vec<&str> = keys.iter().copied().filter(|text| refusal(text, scheme).is_none()).collect();
            assert_eq!(accepted, Vec::<&str>::new(), "{scheme:?}");
        }
    }

    #[test]
    fn test_shifted_digits_and_symbols_cannot_be_pressed_where_shift_changes_the_key_name() {
        for text in ["ctrl+shift+2", "ctrl+shift+/", "cmd+shift+["] {
            assert!(!chord(text).is_pressable(true), "{text}");
            assert!(chord(text).is_pressable(false), "{text}");
        }
        for text in ["ctrl+shift+j", "ctrl+shift+tab", "shift+f5", "ctrl+@", "ctrl+2"] {
            assert!(chord(text).is_pressable(true), "{text}");
        }
    }
}
