//! 터미널 프로그램이 마우스 보고 모드(xterm의 `ESC[?1000h`·`1002h`·`1003h`)를 켰을 때 마우스 조작을 프로그램에 보낼 바이트로 바꾼다.
//!
//! Claude Code·vim·htop처럼 마우스를 직접 받는 프로그램은 이 모드를 켜고, 터미널은 클릭·끌기·휠을 글자 선택 대신 프로그램에 보낸다.
//! 터미널 자체의 글자 선택이 필요하면 Shift(또는 Option/Alt)를 누른 채 끈다(xterm·alacritty 관례).

/// 프로그램에 알리는 마우스 단추. 휠 한 칸은 단추를 한 번 누른 것으로 알린다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
    /// 단추를 누르지 않은 채 움직임(모든 움직임 모드 `1003h`에서만 알린다).
    None,
}

/// 마우스 조작의 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportAction {
    Press,
    Release,
    /// 움직임(단추를 누른 채 끌기 또는 단추 없이 움직임).
    Motion,
}

/// 프로그램이 켠 마우스 보고 모드. 모두 꺼져 있으면 마우스는 터미널 자체의 선택·스크롤에 쓰인다.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MouseModes {
    // -- 무엇을 알리나 --
    /// 누름·뗌을 알린다(`1000h`).
    pub click: bool,
    /// 단추를 누른 채 움직임도 알린다(`1002h`).
    pub drag: bool,
    /// 모든 움직임을 알린다(`1003h`).
    pub motion: bool,
    // -- 어떻게 쓰나 --
    /// `ESC[<…M` 꼴(`1006h`). 꺼져 있으면 옛 `ESC[M` 세 바이트 꼴이다.
    pub sgr: bool,
    /// 옛 꼴의 좌표를 UTF-8 글자로 쓴다(`1005h`). 223칸 너머도 알릴 수 있다.
    pub utf8: bool,
}

impl MouseModes {
    /// 프로그램이 마우스를 받고 있다(누름·끌기·움직임 중 하나라도 켜짐).
    pub fn reporting(&self) -> bool {
        self.click || self.drag || self.motion
    }
}

/// 프로그램에 알릴 마우스 조작 하나. 칸 좌표는 보이는 화면 기준 0부터다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseReport {
    pub button: ReportButton,
    pub action: ReportAction,
    pub column: usize,
    pub line: usize,
    pub shift: bool,
    pub alt: bool,
    pub control: bool,
}

/// 마우스 보고 모드가 켜져 있어도 터미널 자체의 글자 선택을 쓰게 하는 조합인지. Shift 또는 Option(Alt)을 누른 채면 그렇다.
///
/// Examples
/// --------
/// | Shift | Option | 결과  |
/// |-------|--------|-------|
/// | 아니오 | 아니오 | false |
/// | 예    | 아니오 | true  |
/// | 아니오 | 예     | true  |
pub fn forces_selection(
    shift: bool,
    alt: bool,
) -> bool {
    shift || alt
}

/// 마우스 조작을 프로그램에 보낼 바이트. 지금 모드가 그 조작을 알리지 않거나 옛 꼴이 담지 못하는 먼 칸이면 None이다.
///
/// 단추 번호는 왼쪽 0·가운데 1·오른쪽 2·휠 위 64·휠 아래 65이고, 움직임은 32를, Shift 4·Alt 8·Ctrl 16을 더한다.
/// SGR 꼴은 뗌을 `m`으로 끝내고 단추 번호를 그대로 둔다. 옛 꼴은 뗌을 단추 3으로 쓰고 휠의 뗌은 알리지 않는다.
///
/// Examples
/// --------
/// | 모드          | 조작                 | 결과              |
/// |---------------|----------------------|-------------------|
/// | 누름·SGR      | 왼쪽 누름 (칸 0, 줄 0) | `ESC[<0;1;1M`   |
/// | 누름·SGR      | 왼쪽 뗌 (칸 4, 줄 2)   | `ESC[<0;5;3m`   |
/// | 끌기·SGR      | 왼쪽 끌기 (칸 1, 줄 0) | `ESC[<32;2;1M`  |
/// | 누름          | 왼쪽 끌기             | None              |
/// | 누름·옛 꼴    | 왼쪽 누름 (칸 0, 줄 0) | `ESC[M` ` !!`  |
/// | 누름·SGR      | 휠 위 (칸 0, 줄 0)     | `ESC[<64;1;1M`  |
/// | 꺼짐          | 무엇이든              | None              |
pub fn mouse_report_bytes(
    report: &MouseReport,
    modes: MouseModes,
) -> Option<Vec<u8>> {
    let is_wheel = matches!(report.button, ReportButton::WheelUp | ReportButton::WheelDown);
    // 모드마다 알리는 조작이 다르다: 누름 모드는 누름·뗌만, 끌기 모드는 단추를 누른 채 움직임까지, 움직임 모드는 모든 움직임까지.
    let wanted = match report.action {
        ReportAction::Press => modes.reporting(),
        ReportAction::Release => modes.reporting() && !is_wheel,
        ReportAction::Motion if report.button == ReportButton::None => modes.motion,
        ReportAction::Motion => modes.drag || modes.motion,
    };
    let base: u32 = match report.button {
        ReportButton::Left => 0,
        ReportButton::Middle => 1,
        ReportButton::Right => 2,
        ReportButton::None => 3,
        ReportButton::WheelUp => 64,
        ReportButton::WheelDown => 65,
    };
    let modifiers = u32::from(report.shift) * 4 + u32::from(report.alt) * 8 + u32::from(report.control) * 16;
    let motion = if report.action == ReportAction::Motion { 32 } else { 0 };
    let column = report.column as u32 + 1;
    let line = report.line as u32 + 1;
    let mut bytes = None;
    if wanted && modes.sgr {
        let end = if report.action == ReportAction::Release { 'm' } else { 'M' };
        bytes = Some(format!("\x1b[<{};{column};{line}{end}", base + motion + modifiers).into_bytes());
    } else if wanted {
        // 옛 꼴은 뗌을 어느 단추인지 없이 3으로 알린다.
        let button = if report.action == ReportAction::Release { 3 } else { base };
        bytes = legacy_bytes(32 + button + motion + modifiers, 32 + column, 32 + line, modes.utf8);
    }
    bytes
}

/// 옛 꼴(`ESC[M` + 단추 + 칸 + 줄). 값은 이미 32를 더한 것이다. 한 바이트 꼴은 255까지, UTF-8 꼴은 2047까지 담고 넘으면 None이다.
fn legacy_bytes(
    button: u32,
    column: u32,
    line: u32,
    utf8: bool,
) -> Option<Vec<u8>> {
    let limit = if utf8 { 0x7ff } else { 0xff };
    let mut bytes = None;
    if column <= limit && line <= limit {
        let mut out = b"\x1b[M".to_vec();
        out.push(button as u8);
        for value in [column, line] {
            if utf8 {
                let mut buffer = [0u8; 4];
                out.extend_from_slice(char::from_u32(value).unwrap_or(' ').encode_utf8(&mut buffer).as_bytes());
            } else {
                out.push(value as u8);
            }
        }
        bytes = Some(out);
    }
    bytes
}

/// 마우스를 받지 않는 대체 화면 프로그램(less·옛 vim 등)에 휠을 화살표 키로 보낼 바이트(alacritty·xterm의 alternate scroll).
/// `n_lines`가 양수면 위 화살표, 음수면 아래 화살표를 그 수만큼 보낸다. 프로그램이 커서 키 모드(`ESC[?1h`)를 켰으면 `ESC O` 꼴이다.
///
/// Examples
/// --------
/// | 줄 수 | 커서 키 모드 | 결과                |
/// |-------|--------------|---------------------|
/// | 2     | 끔           | `ESC[A ESC[A`      |
/// | -1    | 켬           | `ESC O B`          |
/// | 0     | 끔           | (빈 바이트)         |
pub fn alternate_scroll_bytes(
    n_lines: i32,
    app_cursor: bool,
) -> Vec<u8> {
    let arrow = match (n_lines > 0, app_cursor) {
        (true, false) => b"\x1b[A",
        (true, true) => b"\x1bOA",
        (false, false) => b"\x1b[B",
        (false, true) => b"\x1bOB",
    };
    arrow.repeat(n_lines.unsigned_abs() as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(
        button: ReportButton,
        action: ReportAction,
        column: usize,
        line: usize,
    ) -> MouseReport {
        MouseReport { button, action, column, line, shift: false, alt: false, control: false }
    }

    const CLICK_SGR: MouseModes = MouseModes { click: true, drag: false, motion: false, sgr: true, utf8: false };
    const DRAG_SGR: MouseModes = MouseModes { click: true, drag: true, motion: false, sgr: true, utf8: false };

    fn text(bytes: Option<Vec<u8>>) -> Option<String> {
        bytes.map(|bytes| String::from_utf8_lossy(&bytes).to_string())
    }

    #[test]
    fn test_sgr_reports_press_release_and_drag_with_one_based_cells() {
        let left = ReportButton::Left;
        assert_eq!(
            text(mouse_report_bytes(&report(left, ReportAction::Press, 0, 0), CLICK_SGR)).as_deref(),
            Some("\x1b[<0;1;1M")
        );
        assert_eq!(
            text(mouse_report_bytes(&report(left, ReportAction::Release, 4, 2), CLICK_SGR)).as_deref(),
            Some("\x1b[<0;5;3m")
        );
        assert_eq!(
            text(mouse_report_bytes(&report(left, ReportAction::Motion, 1, 0), DRAG_SGR)).as_deref(),
            Some("\x1b[<32;2;1M")
        );
        let right = report(ReportButton::Right, ReportAction::Press, 0, 0);
        assert_eq!(
            text(mouse_report_bytes(&MouseReport { shift: true, control: true, ..right }, CLICK_SGR)).as_deref(),
            Some("\x1b[<22;1;1M")
        );
    }

    #[test]
    fn test_each_mode_reports_only_its_own_kinds_of_motion() {
        let drag = report(ReportButton::Left, ReportAction::Motion, 0, 0);
        let hover = report(ReportButton::None, ReportAction::Motion, 0, 0);
        // 누름 모드는 끌기를 알리지 않고, 끌기 모드는 단추 없는 움직임을 알리지 않는다.
        assert_eq!(mouse_report_bytes(&drag, CLICK_SGR), None);
        assert_eq!(mouse_report_bytes(&hover, DRAG_SGR), None);
        let all = MouseModes { motion: true, ..CLICK_SGR };
        assert_eq!(text(mouse_report_bytes(&hover, all)).as_deref(), Some("\x1b[<35;1;1M"));
        // 모드가 꺼져 있으면 아무것도 보내지 않는다.
        assert_eq!(
            mouse_report_bytes(&report(ReportButton::Left, ReportAction::Press, 0, 0), MouseModes::default()),
            None
        );
    }

    #[test]
    fn test_wheel_is_a_press_of_buttons_64_and_65_without_a_release() {
        let up = report(ReportButton::WheelUp, ReportAction::Press, 0, 0);
        let down = report(ReportButton::WheelDown, ReportAction::Press, 2, 1);
        assert_eq!(text(mouse_report_bytes(&up, CLICK_SGR)).as_deref(), Some("\x1b[<64;1;1M"));
        assert_eq!(text(mouse_report_bytes(&down, CLICK_SGR)).as_deref(), Some("\x1b[<65;3;2M"));
        assert_eq!(mouse_report_bytes(&report(ReportButton::WheelUp, ReportAction::Release, 0, 0), CLICK_SGR), None);
    }

    #[test]
    fn test_legacy_encoding_writes_three_bytes_and_skips_cells_it_cannot_hold() {
        let click = MouseModes { sgr: false, ..CLICK_SGR };
        assert_eq!(
            mouse_report_bytes(&report(ReportButton::Left, ReportAction::Press, 0, 0), click),
            Some(b"\x1b[M !!".to_vec())
        );
        // 옛 꼴의 뗌은 단추 3이다.
        assert_eq!(
            mouse_report_bytes(&report(ReportButton::Left, ReportAction::Release, 0, 0), click),
            Some(b"\x1b[M#!!".to_vec())
        );
        // 한 바이트는 223칸까지만 담는다. UTF-8 꼴은 더 먼 칸도 담는다.
        assert_eq!(mouse_report_bytes(&report(ReportButton::Left, ReportAction::Press, 300, 0), click), None);
        let utf8 = MouseModes { utf8: true, ..click };
        assert_eq!(
            text(mouse_report_bytes(&report(ReportButton::Left, ReportAction::Press, 300, 0), utf8)),
            Some(format!("\x1b[M {}!", char::from_u32(333).unwrap()))
        );
    }

    #[test]
    fn test_alternate_scroll_sends_arrows_in_the_cursor_key_mode() {
        assert_eq!(alternate_scroll_bytes(2, false), b"\x1b[A\x1b[A".to_vec());
        assert_eq!(alternate_scroll_bytes(-1, true), b"\x1bOB".to_vec());
        assert!(alternate_scroll_bytes(0, false).is_empty());
    }

    #[test]
    fn test_shift_or_option_forces_the_terminal_selection() {
        assert!(!forces_selection(false, false));
        assert!(forces_selection(true, false));
        assert!(forces_selection(false, true));
    }
}
