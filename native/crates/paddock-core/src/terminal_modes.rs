//! 터미널 모드(붙여넣기 감싸기·대체 화면·마우스 보고 등)를 기억하는 순수 규칙. 운영체제 호출도 터미널 에뮬레이터 타입도 없다.
//!
//! 링 버퍼(`replay_ring`)가 오래된 출력을 밀어내면 그 출력이 켜거나 끈 모드가 재생에서 사라진다.
//! 오래 쓴 에이전트 터미널은 시작 때 한 번 낸 붙여넣기 감싸기(`ESC [ ? 2004 h`)가 밀려나, 재접속한 앱이 감싸기를 꺼진 것으로 본다.
//! `ModeTracker`는 밀려난 바이트를 순서대로 훑어 모드 상태를 기억하고, 재생 맨 앞에 붙일 접두를 만든다.

/// 에이전트(앞쪽 프로그램 이름). 셋 다 입력을 받는 동안 늘 붙여넣기 감싸기를 켠다.
pub const AGENT_PROGRAMS: [&str; 3] = ["claude", "codex", "agy"];

/// 기억하는 모드: (번호, 기본값이 켜짐인가). 앱 터미널(alacritty)이 해석하는 모드만 담는다.
/// 대체 화면은 1049만 해석하므로 47·1047은 기억하지 않는다. 접두는 이 순서로 낸다(대체 화면이 먼저).
const MODES: [(u16, bool); 12] = [
    (1049, false),
    (1, false),
    (7, true),
    (25, true),
    (1000, false),
    (1002, false),
    (1003, false),
    (1004, false),
    (1005, false),
    (1006, false),
    (1007, true),
    (2004, false),
];

/// 열린 이스케이프 열을 따로 모으는 칸 크기. 모드 열(`? 1 ; 2 5 ; 2004`)은 이보다 훨씬 짧다.
const PARAM_BYTES: usize = 48;

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
const CAN: u8 = 0x18;
const SUB: u8 = 0x1a;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Parse {
    /// 보통 글자.
    Ground,
    /// `ESC` 바로 뒤.
    Esc,
    /// `ESC` 뒤 중간 문자(`ESC ( B`의 `(`) 뒤. 끝 문자 하나가 남았다.
    EscMiddle,
    /// `CSI`(`ESC [`) 안.
    Csi,
    /// 문자열 열(OSC·DCS·APC·PM·SOS) 안. BEL 또는 `ESC`로 끝난다.
    Text,
}

/// 밀려나는 바이트를 순서대로 먹어 모드 상태를 기억하는 상태 기계.
///
/// 조각 경계에 걸친 열도 이어서 읽는다. 기본값과 다른 모드만 `prefix`로 낸다.
#[derive(Clone, Debug)]
pub struct ModeTracker {
    parse: Parse,
    // `CSI` 안에서 모은 인자 바이트(`?`·숫자·`;`).
    params: [u8; PARAM_BYTES],
    n_params: usize,
    // 인자가 칸을 넘쳤거나 중간 문자가 끼어 이 열은 모드 열이 아니다.
    is_ignored: bool,
    // `MODES` 순서의 현재 값(켜짐이면 비트 1).
    values: u16,
}

impl Default for ModeTracker {
    fn default() -> Self {
        Self {
            parse: Parse::Ground,
            params: [0; PARAM_BYTES],
            n_params: 0,
            is_ignored: false,
            values: Self::defaults(),
        }
    }
}

impl ModeTracker {
    pub fn new() -> Self {
        Self::default()
    }

    fn defaults() -> u16 {
        MODES.iter().enumerate().filter(|(_, (_, is_on))| *is_on).fold(0, |bits, (index, _)| bits | (1 << index))
    }

    /// 바이트를 순서대로 먹는다. 보통 글자 구간은 `ESC`를 찾아 건너뛰므로 뜨거운 경로에서 싸다.
    pub fn feed(
        &mut self,
        data: &[u8],
    ) {
        let mut at = 0;
        while at < data.len() {
            if self.parse == Parse::Ground {
                match data[at..].iter().position(|byte| *byte == ESC) {
                    Some(offset) => at += offset,
                    None => break,
                }
            }
            self.feed_byte(data[at]);
            at += 1;
        }
    }

    /// 열린 이스케이프 열이 있으면 `rest`의 앞부분으로 그 열을 닫고, 먹은 바이트 수를 돌려준다. 열려 있지 않으면 0이다.
    ///
    /// 링이 이스케이프 열 중간에서 시작할 때, 그 꼬리를 접두에 반영하고 재생에서는 덜어 내려는 것이다.
    pub fn finish_pending(
        &mut self,
        rest: &[u8],
    ) -> usize {
        let mut n_eaten = 0;
        while self.parse != Parse::Ground && n_eaten < rest.len() {
            self.feed_byte(rest[n_eaten]);
            n_eaten += 1;
        }
        n_eaten
    }

    fn feed_byte(
        &mut self,
        byte: u8,
    ) {
        match self.parse {
            Parse::Ground => {
                if byte == ESC {
                    self.parse = Parse::Esc;
                }
            }
            Parse::Esc => match byte {
                b'[' => {
                    self.parse = Parse::Csi;
                    self.n_params = 0;
                    self.is_ignored = false;
                }
                b']' | b'P' | b'_' | b'^' | b'X' => self.parse = Parse::Text,
                b'c' => {
                    // 전체 초기화: 모든 모드가 기본값으로 돌아간다.
                    self.values = Self::defaults();
                    self.parse = Parse::Ground;
                }
                0x20..=0x2f => self.parse = Parse::EscMiddle,
                ESC => {}
                CAN | SUB => self.parse = Parse::Ground,
                0..=0x1f => {}
                _ => self.parse = Parse::Ground,
            },
            Parse::EscMiddle => match byte {
                0x20..=0x2f => {}
                ESC => self.parse = Parse::Esc,
                0..=0x1f if byte != CAN && byte != SUB => {}
                _ => self.parse = Parse::Ground,
            },
            Parse::Csi => match byte {
                0x30..=0x3f => {
                    if self.n_params < PARAM_BYTES {
                        self.params[self.n_params] = byte;
                        self.n_params += 1;
                    } else {
                        self.is_ignored = true;
                    }
                }
                0x20..=0x2f => self.is_ignored = true,
                0x40..=0x7e => {
                    if !self.is_ignored && matches!(byte, b'h' | b'l') {
                        self.apply(byte == b'h');
                    }
                    self.parse = Parse::Ground;
                }
                ESC => self.parse = Parse::Esc,
                CAN | SUB => self.parse = Parse::Ground,
                0..=0x1f | 0x7f => {}
                _ => self.parse = Parse::Ground,
            },
            Parse::Text => match byte {
                BEL | CAN | SUB => self.parse = Parse::Ground,
                ESC => self.parse = Parse::Esc,
                _ => {}
            },
        }
    }

    // `CSI ? Pm ; Pm h|l`의 모드 번호마다 값을 바꾼다. `?`로 시작하지 않거나 숫자가 아닌 칸은 건너뛴다.
    fn apply(
        &mut self,
        is_on: bool,
    ) {
        let params = &self.params[..self.n_params];
        if let Some((b'?', numbers)) = params.split_first() {
            for number in numbers.split(|byte| *byte == b';') {
                if number.is_empty() || !number.iter().all(u8::is_ascii_digit) {
                    continue;
                }
                let value = number
                    .iter()
                    .fold(0u32, |sum, digit| sum.saturating_mul(10).saturating_add(u32::from(digit - b'0')));
                if let Some(index) = MODES.iter().position(|(mode, _)| u32::from(*mode) == value) {
                    if is_on {
                        // 마우스 보고(1000·1002·1003)와 마우스 좌표 방식(1005·1006)은 각 묶음에서 하나만 켜진다. 켜면 같은 묶음의 나머지는 꺼진다.
                        let group: &[u16] = match value {
                            1000 | 1002 | 1003 => &[1000, 1002, 1003],
                            1005 | 1006 => &[1005, 1006],
                            _ => &[],
                        };
                        for (other, (mode, _)) in MODES.iter().enumerate() {
                            if group.contains(mode) {
                                self.values &= !(1 << other);
                            }
                        }
                        self.values |= 1 << index;
                    } else {
                        self.values &= !(1 << index);
                    }
                }
            }
        }
    }

    /// 기본값과 다른 모드만 켜거나 끄는 열을 이어 붙인 접두. 모두 기본값이면 비어 있다.
    ///
    /// Examples
    /// --------
    /// | 밀려난 출력                    | 접두                       |
    /// |--------------------------------|----------------------------|
    /// | (없음)                         | (빈 값)                    |
    /// | `ESC[?2004h`                   | `ESC[?2004h`              |
    /// | `ESC[?2004h` … `ESC[?2004l` | (빈 값)                    |
    /// | `ESC[?25l`                     | `ESC[?25l`                |
    /// | `ESC[?1049h` + `ESC[?1;2004h` | `ESC[?1049h` ` + `ESC[?1h` ` + `ESC[?2004h` |
    pub fn prefix(&self) -> Vec<u8> {
        let defaults = Self::defaults();
        let mut out = Vec::new();
        for (index, (mode, _)) in MODES.iter().enumerate() {
            let bit = 1u16 << index;
            if (self.values ^ defaults) & bit != 0 {
                let letter = if self.values & bit != 0 { 'h' } else { 'l' };
                out.extend_from_slice(format!("\x1b[?{mode}{letter}").as_bytes());
            }
        }
        out
    }
}

/// 붙여넣기를 감싸서 보낼지 정한다. 터미널이 감싸기를 켰다고 보면 감싸고, 아니어도 재생 앞이 잘린 에이전트 터미널이면 감싼다.
///
/// 재생 앞이 잘리면 시작 때 낸 감싸기 켜기가 사라져 모드가 꺼져 보인다(옛 데몬은 접두를 붙이지 않는다). 에이전트(`AGENT_PROGRAMS`)는
/// 입력을 받는 동안 늘 감싸기를 켜므로 이 경우 켜진 것으로 본다. 셸이나 다른 프로그램은 모드를 그대로 따른다.
///
/// Examples
/// --------
/// | 모드 켜짐 | 재생 앞 잘림 | 앞쪽 프로그램 | 결과   |
/// |-----------|--------------|---------------|--------|
/// | 예        | 아무거나     | 아무거나      | 감쌈   |
/// | 아니오    | 예           | `claude`      | 감쌈   |
/// | 아니오    | 예           | `agy`         | 감쌈   |
/// | 아니오    | 예           | `bash`        | 안 감쌈 |
/// | 아니오    | 예           | 없음          | 안 감쌈 |
/// | 아니오    | 아니오       | `claude`      | 안 감쌈 |
pub fn is_paste_wrapped(
    mode_on: bool,
    is_replay_cut: bool,
    program: Option<&str>,
) -> bool {
    mode_on || (is_replay_cut && program.is_some_and(|name| AGENT_PROGRAMS.contains(&name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefix_of(chunks: &[&[u8]]) -> String {
        let mut tracker = ModeTracker::new();
        for chunk in chunks {
            tracker.feed(chunk);
        }
        String::from_utf8(tracker.prefix()).expect("prefix is ASCII")
    }

    #[test]
    fn test_nothing_evicted_gives_no_prefix() {
        assert_eq!(prefix_of(&[]), "");
        assert_eq!(prefix_of(&[b"plain text\r\n\x1b[31mred\x1b[0m"]), "");
    }

    #[test]
    fn test_bracketed_paste_set_then_reset_cancels() {
        assert_eq!(prefix_of(&[b"\x1b[?2004h"]), "\x1b[?2004h");
        assert_eq!(prefix_of(&[b"\x1b[?2004h abc \x1b[?2004l"]), "");
        assert_eq!(prefix_of(&[b"\x1b[?2004h\x1b[?2004l\x1b[?2004h"]), "\x1b[?2004h");
    }

    #[test]
    fn test_sequence_split_across_chunks_is_read() {
        assert_eq!(prefix_of(&[b"text\x1b", b"[", b"?20", b"04", b"h"]), "\x1b[?2004h");
        assert_eq!(prefix_of(&[b"\x1b[?2004h", b"\x1b[?20", b"04l"]), "");
    }

    #[test]
    fn test_several_numbers_in_one_sequence() {
        assert_eq!(prefix_of(&[b"\x1b[?1;2004;1006h"]), "\x1b[?1h\x1b[?1006h\x1b[?2004h");
        assert_eq!(prefix_of(&[b"\x1b[?1;2004;1006h\x1b[?2004;1l"]), "\x1b[?1006h");
    }

    #[test]
    fn test_defaults_on_modes_are_emitted_only_when_off() {
        assert_eq!(prefix_of(&[b"\x1b[?25l"]), "\x1b[?25l");
        assert_eq!(prefix_of(&[b"\x1b[?25l\x1b[?25h"]), "");
        assert_eq!(prefix_of(&[b"\x1b[?7l\x1b[?1007l"]), "\x1b[?7l\x1b[?1007l");
    }

    #[test]
    fn test_alt_screen_comes_first_and_mouse_modes_are_independent() {
        assert_eq!(
            prefix_of(&[b"\x1b[?2004h\x1b[?1000h\x1b[?1006h\x1b[?1049h"]),
            "\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b[?2004h"
        );
        assert_eq!(prefix_of(&[b"\x1b[?1049h\x1b[?1049l"]), "");
        // 앱 터미널이 해석하지 않는 47·1047은 기억하지 않는다.
        assert_eq!(prefix_of(&[b"\x1b[?47h\x1b[?1047h"]), "");
    }

    #[test]
    fn test_mouse_report_modes_replace_each_other_and_so_do_the_encodings() {
        // 1000·1002·1003 중 하나를 켜면 나머지는 꺼지고, 끌 때는 자기 것만 꺼진다.
        assert_eq!(prefix_of(&[b"\x1b[?1000h\x1b[?1002h\x1b[?1002l"]), "");
        assert_eq!(prefix_of(&[b"\x1b[?1003h\x1b[?1000h"]), "\x1b[?1000h");
        assert_eq!(prefix_of(&[b"\x1b[?1000h\x1b[?1003l"]), "\x1b[?1000h");
        // 1005·1006도 서로 끈다.
        assert_eq!(prefix_of(&[b"\x1b[?1006h\x1b[?1005h"]), "\x1b[?1005h");
        // Claude가 내는 순서.
        assert_eq!(prefix_of(&[b"\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h"]), "\x1b[?1003h\x1b[?1006h");
    }

    #[test]
    fn test_full_reset_returns_to_defaults() {
        assert_eq!(prefix_of(&[b"\x1b[?2004h\x1b[?1049h\x1b[?25l\x1bc"]), "");
        assert_eq!(prefix_of(&[b"\x1bc\x1b[?2004h"]), "\x1b[?2004h");
    }

    #[test]
    fn test_other_sequences_and_text_do_not_change_modes() {
        // 모드가 아닌 CSI·중간 문자가 낀 열·문자열 열 안의 글은 무시한다.
        let noise: &[u8] = b"\x1b[1;2H\x1b[?2004$p\x1b(B\x1b]0;[?2004h title\x07\x1bPq ?2004h\x1b\\\x1b[2004h";
        assert_eq!(prefix_of(&[noise]), "");
        // 길이가 칸을 넘는 열은 모드 열로 읽지 않는다.
        let long = format!("\x1b[?{}h", "1;".repeat(PARAM_BYTES));
        assert_eq!(prefix_of(&[long.as_bytes()]), "");
    }

    #[test]
    fn test_cancelled_sequence_starts_over() {
        // CAN이 열을 끊고, 새 ESC는 열을 새로 시작한다.
        assert_eq!(prefix_of(&[b"\x1b[?20\x18 04h"]), "");
        assert_eq!(prefix_of(&[b"\x1b[?20\x1b[?2004h"]), "\x1b[?2004h");
    }

    #[test]
    fn test_finish_pending_eats_the_tail_of_an_open_sequence() {
        let mut tracker = ModeTracker::new();
        tracker.feed(b"abc\x1b[?20");
        assert_eq!(tracker.finish_pending(b"04h rest"), 3);
        assert_eq!(tracker.prefix(), b"\x1b[?2004h");
        // 열려 있지 않으면 아무것도 먹지 않는다.
        assert_eq!(tracker.finish_pending(b"more"), 0);
    }

    #[test]
    fn test_paste_wrapping_follows_the_mode_except_for_cut_agent_replays() {
        for (mode_on, is_cut, program, expected) in [
            (true, false, None, true),
            (true, true, Some("bash"), true),
            (false, true, Some("claude"), true),
            (false, true, Some("codex"), true),
            (false, true, Some("agy"), true),
            (false, true, Some("bash"), false),
            (false, true, None, false),
            (false, false, Some("claude"), false),
        ] {
            assert_eq!(is_paste_wrapped(mode_on, is_cut, program), expected, "{mode_on} {is_cut} {program:?}");
        }
    }
}
