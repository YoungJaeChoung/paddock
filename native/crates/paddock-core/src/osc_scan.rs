//! 터미널 출력 바이트에서 OSC 시퀀스(`ESC ] 번호 ; 내용 BEL` 또는 `… ESC \`)를 읽는 스캐너.
//!
//! 데몬이 터미널 출력을 처음 보는 자리에서 셸이 알리는 현재 폴더(OSC 7), 에이전트가 알리는 상태(OSC 7501),
//! 프로그램이 정하는 제목(OSC 0·2)을 읽는 데 쓴다. 출력은 임의 크기 조각으로 오므로 시퀀스가 조각 경계에 걸려도 읽도록
//! 읽는 도중의 상태와 본문을 다음 호출로 넘긴다. 이 모듈은 화면을 그리지 않으며 필요한 OSC 말고는 아무것도 하지 않는다.

/// 본문 한 개가 가질 수 있는 최대 바이트 수. 이보다 긴 시퀀스(큰 클립보드 내용 등)는 끝까지 읽지 않고 버린다.
/// 단, 에이전트 상태 신호(`7501;`로 시작)는 `status_body`의 한도 안에서 끝까지 읽고, 식별 칸만 남겨 이벤트로 낸다.
pub const MAX_BODY_BYTES: usize = 512;

/// 한도를 넘어도 끝까지 읽는 상태 신호 본문의 머리 글자.
const STATUS_HEAD: &[u8] = b"7501;";

/// 긴 상태 신호 본문을 읽는 규칙. 본문은 `:`로 나뉜 `이름=값` 칸이다.
/// 해석에 필요한 것은 짧은 식별 칸뿐이고 `msg`·`title`·`progress` 같은 칸이 길어지므로, 긴 본문은 식별 칸만 모아 다시 만든다.
/// 칸 순서에 기대지 않는다 — 서브에이전트 표지(`id`)가 긴 `msg` 뒤에 와도 놓치지 않으려는 것이다.
mod status_body {
    /// 모아 두는 식별 칸의 이름. 이 칸들만 해석(`agent_model::parse_program_status`)에 쓰인다.
    pub const IDENTITY_FIELDS: [&[u8]; 4] = [b"state", b"app", b"id", b"kind"];
    /// 칸 하나(`이름=값`)가 가질 수 있는 최대 바이트 수. 식별 칸 값은 짧은 이름·식별자라 이 안에 든다.
    /// 식별 칸이 이를 넘으면 값이 잘렸는지 알 수 없으므로 그 신호를 통째로 버린다(서브에이전트 신호를 터미널 전체 상태로 읽는 것보다 안전).
    pub const MAX_FIELD_BYTES: usize = 64;
    /// 본문 전체의 최대 바이트 수. 도구 결과·긴 메시지를 담은 정상 신호는 수 KiB이고, 이보다 길면 끝나지 않는 시퀀스 뒤에
    /// 일반 출력이 이어진 것으로 보고 버린다 — 한도가 없으면 한참 뒤의 BEL이 낡은 신호를 완성해 현재 상태를 덮는다.
    pub const MAX_TOTAL_BYTES: usize = 16 * 1024;
}

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;

/// 읽은 OSC 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OscEvent {
    /// OSC 7: 셸이 알린 현재 폴더(주소이거나 경로).
    Cwd(String),
    /// OSC 7501: 에이전트가 알린 상태 본문(해석은 `agent_model::parse_program_status`가 한다).
    ProgramStatus(String),
    /// OSC 0·2: 터미널 제목.
    Title(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    /// OSC 밖.
    #[default]
    Ground,
    /// ESC를 읽었다. 다음이 `]`이면 OSC가 시작된다.
    Escape,
    /// OSC 본문을 모으는 중.
    Body,
    /// 본문 중 ESC를 읽었다. 다음이 `\`이면 끝이고 `]`이면 새 OSC다.
    BodyEscape,
    /// 너무 긴 본문을 끝까지 버리는 중.
    Skip,
    SkipEscape,
    /// 한도를 넘은 상태 신호를 끝까지 읽는 중. 식별 칸만 `StatusFilter`에 모은다.
    Hold,
    /// `Hold` 중 ESC를 읽었다. 다음이 `\`이면 끝이고 `]`이면 새 OSC다.
    HoldEscape,
}

/// OSC 스캐너. 터미널마다 하나씩 쥐고 출력 조각을 순서대로 `feed`한다.
#[derive(Debug, Default)]
pub struct OscScanner {
    state: State,
    body: Vec<u8>,
    filter: StatusFilter,
}

/// 긴 상태 신호 본문에서 식별 칸만 모으는 중간 상태.
#[derive(Debug, Default)]
struct StatusFilter {
    /// 모은 식별 칸(`:`로 이음).
    kept: Vec<u8>,
    /// 읽는 중인 칸. `MAX_FIELD_BYTES`까지만 담는다.
    field: Vec<u8>,
    /// 읽는 중인 칸이 `MAX_FIELD_BYTES`를 넘었다.
    field_over: bool,
    /// 식별 칸 값이 한도를 넘어 신호 전체를 버리기로 했다.
    poisoned: bool,
    /// 지금까지 읽은 본문 바이트 수(머리 글자 `7501;` 제외).
    n_read: usize,
}

impl StatusFilter {
    fn push(
        &mut self,
        byte: u8,
    ) {
        self.n_read += 1;
        if byte == b':' {
            self.end_field();
        } else if self.field.len() < status_body::MAX_FIELD_BYTES {
            self.field.push(byte);
        } else {
            self.field_over = true;
        }
    }

    /// 읽던 칸을 끝낸다. 식별 칸이면 모으고(한도를 넘었으면 신호를 버리기로 하고), 아니면 값을 버린다.
    fn end_field(&mut self) {
        let name = self.field.split(|byte| *byte == b'=').next().unwrap_or(&[]);
        if status_body::IDENTITY_FIELDS.contains(&name) {
            if self.field_over {
                self.poisoned = true;
            } else {
                if !self.kept.is_empty() {
                    self.kept.push(b':');
                }
                self.kept.extend_from_slice(&self.field);
            }
        }
        self.field.clear();
        self.field_over = false;
    }

    fn exceeds_total(&self) -> bool {
        self.n_read > status_body::MAX_TOTAL_BYTES
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

impl OscScanner {
    /// 출력 조각 하나를 읽고, 그 조각에서 끝난 OSC를 순서대로 돌려준다.
    ///
    /// 끝나지 않은 시퀀스는 다음 호출로 이어진다(최대 `MAX_BODY_BYTES`). 본문 중 새 `ESC ]`가 오면 앞 시퀀스는 버리고 새로 시작한다.
    /// 한도를 넘은 상태 신호(7501)는 끝까지 읽어 식별 칸(`state`·`app`·`id`·`kind`)만 남긴 본문으로 이벤트를 낸다.
    /// 식별 칸 값이 `status_body::MAX_FIELD_BYTES`를 넘거나 본문이 `status_body::MAX_TOTAL_BYTES`를 넘으면 그 신호는 버린다. 다른 번호의 긴 본문도 버린다.
    /// 필요한 번호(0·2·7·7501)가 아닌 OSC는 이벤트 없이 지나간다.
    pub fn feed(
        &mut self,
        data: &[u8],
    ) -> Vec<OscEvent> {
        let mut events = Vec::new();
        let mut index = 0;
        while index < data.len() {
            if self.state == State::Ground {
                // 대부분의 출력은 ESC가 없는 글자다. 다음 ESC까지 한 번에 건너뛴다.
                match data[index..].iter().position(|byte| *byte == ESC) {
                    Some(offset) => {
                        index += offset;
                        self.state = State::Escape;
                    }
                    None => index = data.len(),
                }
            } else {
                self.step(data[index], &mut events);
            }
            index += 1;
        }
        events
    }

    fn step(
        &mut self,
        byte: u8,
        events: &mut Vec<OscEvent>,
    ) {
        match self.state {
            State::Ground => {}
            State::Escape => match byte {
                b']' => self.begin(),
                ESC => {}
                _ => self.state = State::Ground,
            },
            State::Body => match byte {
                BEL => self.finish(events),
                ESC => self.state = State::BodyEscape,
                _ if self.body.len() >= MAX_BODY_BYTES => {
                    if self.body.starts_with(STATUS_HEAD) {
                        self.begin_hold(byte);
                    } else {
                        self.body.clear();
                        self.state = State::Skip;
                    }
                }
                _ => self.body.push(byte),
            },
            State::BodyEscape => match byte {
                b'\\' => self.finish(events),
                b']' => self.begin(),
                ESC => {}
                _ => {
                    self.body.clear();
                    self.state = State::Ground;
                }
            },
            State::Skip => match byte {
                BEL => self.state = State::Ground,
                ESC => self.state = State::SkipEscape,
                _ => {}
            },
            State::SkipEscape => match byte {
                b']' => self.begin(),
                ESC => {}
                _ => self.state = State::Ground,
            },
            State::Hold => match byte {
                BEL => self.finish_hold(events),
                ESC => self.state = State::HoldEscape,
                _ => self.hold(byte),
            },
            State::HoldEscape => match byte {
                b'\\' => self.finish_hold(events),
                b']' => self.begin(),
                ESC => {}
                _ => self.abandon(),
            },
        }
    }

    fn begin(&mut self) {
        self.body.clear();
        self.filter.reset();
        self.state = State::Body;
    }

    /// 한도를 넘은 상태 신호를 끝까지 읽는 상태로 넘어간다. 이미 모은 앞부분을 먼저 식별 칸 걸러내기에 흘려 넣고 `byte`부터 이어 읽는다.
    fn begin_hold(
        &mut self,
        byte: u8,
    ) {
        self.filter.reset();
        let head = std::mem::take(&mut self.body);
        for held in &head[STATUS_HEAD.len()..] {
            self.filter.push(*held);
        }
        self.state = State::Hold;
        self.hold(byte);
    }

    fn hold(
        &mut self,
        byte: u8,
    ) {
        self.filter.push(byte);
        if self.filter.exceeds_total() {
            self.abandon();
        }
    }

    /// 읽던 시퀀스를 버리고 바닥 상태로 돌아간다.
    fn abandon(&mut self) {
        self.body.clear();
        self.filter.reset();
        self.state = State::Ground;
    }

    /// 긴 상태 신호의 끝: 식별 칸으로 본문을 다시 만들어 낸다. 식별 칸이 한도를 넘었으면 이벤트 없이 버린다.
    fn finish_hold(
        &mut self,
        events: &mut Vec<OscEvent>,
    ) {
        self.filter.end_field();
        if !self.filter.poisoned {
            self.body.clear();
            self.body.extend_from_slice(STATUS_HEAD);
            self.body.extend_from_slice(&self.filter.kept);
            self.finish(events);
        } else {
            self.abandon();
        }
        self.filter.reset();
    }

    fn finish(
        &mut self,
        events: &mut Vec<OscEvent>,
    ) {
        let text = String::from_utf8_lossy(&self.body).into_owned();
        self.body.clear();
        self.state = State::Ground;
        let (number, content) = text.split_once(';').unwrap_or((text.as_str(), ""));
        let content = content.to_string();
        match number {
            "0" | "2" => events.push(OscEvent::Title(content)),
            "7" => events.push(OscEvent::Cwd(content)),
            "7501" => events.push(OscEvent::ProgramStatus(content)),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_all(
        scanner: &mut OscScanner,
        chunks: &[&[u8]],
    ) -> Vec<OscEvent> {
        chunks.iter().flat_map(|chunk| scanner.feed(chunk)).collect()
    }

    #[test]
    fn test_osc_scan_reads_cwd_status_and_title_with_either_terminator() {
        let mut scanner = OscScanner::default();
        let input = b"before\x1b]7;file://host/home/me\x07mid\x1b]7501;state=working\x1b\\\x1b]0;my title\x07\x1b]2;other\x1b\\after";
        assert_eq!(
            scanner.feed(input),
            vec![
                OscEvent::Cwd("file://host/home/me".to_string()),
                OscEvent::ProgramStatus("state=working".to_string()),
                OscEvent::Title("my title".to_string()),
                OscEvent::Title("other".to_string()),
            ]
        );
    }

    #[test]
    fn test_osc_scan_finds_a_sequence_split_at_every_byte_boundary() {
        let input = b"x\x1b]7501;?\x1b\\y\x1b]7;C:/Users/me\x07z";
        let expected = vec![OscEvent::ProgramStatus("?".to_string()), OscEvent::Cwd("C:/Users/me".to_string())];
        for split in 0..=input.len() {
            let mut scanner = OscScanner::default();
            let (head, tail) = input.split_at(split);
            assert_eq!(scan_all(&mut scanner, &[head, tail]), expected, "split at {split}");
        }
        let mut scanner = OscScanner::default();
        let bytes: Vec<&[u8]> = input.chunks(1).collect();
        assert_eq!(scan_all(&mut scanner, &bytes), expected);
    }

    #[test]
    fn test_osc_scan_ignores_other_sequences_and_plain_escapes() {
        let mut scanner = OscScanner::default();
        let input = b"\x1b[31mred\x1b[0m\x1b]8;;https://example.com\x07link\x1b]52;c;AAAA\x07\x1b]133;A\x07";
        assert!(scanner.feed(input).is_empty());
        // 끝나지 않은 다른 OSC 뒤에 와도 다음 OSC는 읽는다.
        assert_eq!(
            scan_all(&mut scanner, &[b"\x1b]8;;", b"https://a\x07\x1b]7;/tmp\x07"]),
            vec![OscEvent::Cwd("/tmp".to_string())]
        );
    }

    #[test]
    fn test_osc_scan_drops_a_body_longer_than_the_carry_limit_and_recovers() {
        let mut scanner = OscScanner::default();
        let mut long = b"\x1b]0;".to_vec();
        long.extend(std::iter::repeat_n(b'a', MAX_BODY_BYTES + 100));
        long.push(0x07);
        long.extend_from_slice(b"\x1b]7;/ok\x07");
        assert_eq!(scanner.feed(&long), vec![OscEvent::Cwd("/ok".to_string())]);
    }

    /// 긴 `msg` 칸을 `prefix` 뒤에 두고 `suffix`를 이어 붙인 7501 신호.
    fn long_status(
        prefix: &str,
        suffix: &str,
        terminator: &[u8],
    ) -> Vec<u8> {
        let mut input = format!("\x1b]7501;{prefix}msg=").into_bytes();
        input.extend(std::iter::repeat_n(b'A', 668));
        input.extend_from_slice(suffix.as_bytes());
        input.extend_from_slice(terminator);
        input
    }

    fn only_status(events: Vec<OscEvent>) -> String {
        assert_eq!(events.len(), 1, "{events:?}");
        let OscEvent::ProgramStatus(body) = &events[0] else { panic!("not a status: {events:?}") };
        body.clone()
    }

    #[test]
    fn test_osc_scan_keeps_only_the_identity_fields_of_a_status_longer_than_the_carry_limit() {
        for terminator in [&b"\x07"[..], &b"\x1b\\"[..]] {
            let input = long_status("state=done:app=antigravity:", "", terminator);
            assert!(input.len() > MAX_BODY_BYTES + 100);
            assert_eq!(only_status(OscScanner::default().feed(&input)), "state=done:app=antigravity");
        }
    }

    #[test]
    fn test_osc_scan_finds_an_id_that_comes_after_a_long_msg() {
        let input = long_status("state=working:app=antigravity:", ":title=T:id=sub1:kind=x", b"\x07");
        assert_eq!(only_status(OscScanner::default().feed(&input)), "state=working:app=antigravity:id=sub1:kind=x");
    }

    #[test]
    fn test_osc_scan_drops_a_long_status_whose_identity_field_is_over_the_field_limit() {
        let mut input = b"\x1b]7501;state=working:app=antigravity:msg=".to_vec();
        input.extend(std::iter::repeat_n(b'A', 600));
        input.extend_from_slice(b":id=");
        input.extend(std::iter::repeat_n(b'x', status_body::MAX_FIELD_BYTES + 1));
        input.extend_from_slice(b"\x07\x1b]7;/ok\x07");
        assert_eq!(OscScanner::default().feed(&input), vec![OscEvent::Cwd("/ok".to_string())]);
    }

    #[test]
    fn test_osc_scan_keeps_a_long_status_split_at_every_byte_boundary() {
        let input = long_status("state=done:", ":kind=permission:id=sub1", b"\x07");
        let expected = OscScanner::default().feed(&input);
        assert_eq!(only_status(expected.clone()), "state=done:kind=permission:id=sub1");
        for split in 0..=input.len() {
            let mut scanner = OscScanner::default();
            let (head, tail) = input.split_at(split);
            assert_eq!(scan_all(&mut scanner, &[head, tail]), expected, "split at {split}");
        }
        let mut scanner = OscScanner::default();
        let bytes: Vec<&[u8]> = input.chunks(1).collect();
        assert_eq!(scan_all(&mut scanner, &bytes), expected);
    }

    #[test]
    fn test_osc_scan_drops_a_status_over_the_total_limit_so_a_late_bel_gives_no_stale_status() {
        let mut scanner = OscScanner::default();
        // 끝나지 않은 7501 뒤에 한도를 넘는 일반 출력이 오고, 한참 뒤에 BEL이 온다.
        let mut input = b"\x1b]7501;state=working:app=claude-code:msg=".to_vec();
        input.extend(std::iter::repeat_n(b'z', status_body::MAX_TOTAL_BYTES + 10));
        input.push(0x07);
        input.extend_from_slice(b"\x1b]7;/ok\x07");
        assert_eq!(scanner.feed(&input), vec![OscEvent::Cwd("/ok".to_string())]);
        // 한도 안의 긴 신호는 읽는다.
        let mut within = b"\x1b]7501;state=done:app=a:msg=".to_vec();
        within.extend(std::iter::repeat_n(b'z', status_body::MAX_TOTAL_BYTES - 100));
        within.push(0x07);
        assert_eq!(only_status(scanner.feed(&within)), "state=done:app=a");
    }

    #[test]
    fn test_osc_scan_restarts_on_a_new_sequence_while_reading_a_long_status() {
        let mut scanner = OscScanner::default();
        let mut input = long_status("state=done:", "", b"");
        input.extend_from_slice(b"\x1b]7;/ok\x07");
        assert_eq!(scanner.feed(&input), vec![OscEvent::Cwd("/ok".to_string())]);
        // 읽는 중 ESC 뒤에 다른 글자가 오면 버리고 바닥 상태로 돌아간다. 앞 신호의 칸은 다음 신호로 새지 않는다.
        let mut broken = long_status("state=blocked:", "", b"");
        broken.extend_from_slice(b"\x1bx\x1b]7501;state=done\x07");
        assert_eq!(only_status(scanner.feed(&broken)), "state=done");
    }

    #[test]
    fn test_osc_scan_restarts_on_a_new_introducer_inside_an_unfinished_sequence() {
        let mut scanner = OscScanner::default();
        assert_eq!(scanner.feed(b"\x1b]7;/lost\x1b]7;/kept\x07"), vec![OscEvent::Cwd("/kept".to_string())]);
    }
}
