//! 터미널 보기: 격자를 그리는 canvas와 키·마우스·스크롤 이벤트를 격자와 데몬 입력으로 잇는다.
//! 글자는 키 이벤트가 아니라 입력 방식(IME) 경로로 받아 한글 조합 중 글자를 PTY에 보내지 않고 커서 자리에 미리 보여 준다.
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::{Column, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::TermMode;
use gpui_kit::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, EventEmitter, ExternalPaths,
    FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, ModifiersChangedEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, ScrollWheelEvent,
    StatefulInteractiveElement, Styled, Subscription, UTF16Selection, Window, anchored, canvas, deferred, div, point,
    px, size,
};
use paddock_core::app_shortcut::{makes_text, terminal_key_bytes};
use paddock_core::incoming::{Incoming, incoming_of};
use paddock_core::key_encoding::{
    ClipboardKey, KeyInput, ShortcutScheme, clipboard_key, copied_notice_text, copy_on_selection_text, paste_bytes,
};
use paddock_core::mouse_report::{
    MouseModes, MouseReport, ReportAction, ReportButton, alternate_scroll_bytes, forces_selection, mouse_report_bytes,
};
use paddock_core::paste_paths::{ImageKind, PastePlace, paste_path_text};
use paddock_core::terminal_action::{
    SelectionUnit, TerminalAction, opens_terminal_menu, selection_unit, terminal_action, terminal_menu_items,
};
use paddock_core::terminal_modes::is_paste_wrapped;
use paddock_core::theme::menu as menu_size;
use paddock_core::theme::terminal as terminal_size;
use paddock_core::waiting::InputKind;

use crate::chrome::zpx;
use crate::files::clipboard::{parts_of, read_clipboard, text_of};
use crate::terminal::grid::Grid;
use crate::terminal::ime::{ImeState, SentComposition, cells_before};
use crate::terminal::paint::{GlyphCache, PaintInfo, PaintInputs, hsla, paint_grid};
use crate::terminal::palette::default_bg;
use crate::terminal_link::{
    Target, home_folder, is_file, link_at, links_in_row, target_of, terminal_cwd, url_at, urls_in_row,
};
use crate::waiting_model::key_input_kind;

/// 출력이 들어왔는지 확인해 다시 그리는 간격(약 60Hz).
const REFRESH_INTERVAL: Duration = Duration::from_millis(16);

/// 경로가 파일인지 확인한 결과(`file_checks`)의 기억 규칙.
mod link_check {
    use std::time::Duration;

    /// 확인한 결과를 믿는 시간. 지나면 다시 확인한다(그 사이 파일이 생기거나 지워질 수 있다).
    pub const TTL: Duration = Duration::from_secs(3);

    /// 확인해 둔 경로 수가 이 개수를 넘으면 비운다.
    pub const LIMIT: usize = 500;
}

/// 사용자가 파일 경로 링크를 Ctrl+클릭했다. 창이 그 파일을 파일 탭으로 연다.
pub struct OpenLink {
    pub target: Target,
}

/// 링크 키를 누른 채 올린 글자가 가리키는 실제 파일이나 웹 주소.
struct HoverLink {
    /// 화면 줄(위에서 0부터).
    row: i32,
    columns: Range<usize>,
    target: LinkTarget,
}

/// 링크가 여는 것: 파일은 창이 파일 탭으로 열고, 웹 주소는 기본 브라우저가 연다.
#[derive(Clone)]
enum LinkTarget {
    File(Target),
    Url(String),
}

pub struct TerminalView {
    pub grid: Arc<Grid>,
    focus: FocusHandle,
    cache: Rc<RefCell<GlyphCache>>,
    info: Rc<RefCell<PaintInfo>>,
    /// 끌어 고르는 중인 범위. 끄는 동안의 기준은 보기가 쥐고 격자에 다시 놓는다.
    /// 격자의 선택(`term.selection`)은 화면 프로그램이 그 줄을 지우면(ESC[2K 등) 사라져, 격자에만 두면 끌기가 중간에 끊긴다.
    dragging: Option<Selection>,
    /// 마우스 보고 모드인 프로그램에 누름을 알린 단추와 마지막으로 알린 칸(열, 줄). 같은 칸 안의 움직임은 다시 알리지 않는다.
    reported_button: Option<ReportButton>,
    reported_cell: Option<(usize, usize)>,
    /// 한글 조합 상태. 조합 중 글자는 확정될 때까지 PTY에 보내지 않는다.
    ime: ImeState,
    /// 열려 있는 우클릭 메뉴의 자리(창 좌표). 닫혀 있으면 None이다.
    menu_at: Option<gpui_kit::Point<Pixels>>,
    /// 링크 키(Windows·Linux는 Ctrl, macOS는 Cmd)를 누른 채 올린 글자가 실제 파일이나 웹 주소(`http://`·`https://`)를 가리킬 때의 링크.
    /// 밑줄이 그어지고 링크 키+클릭이 파일을 파일 탭으로, 주소를 기본 브라우저로 연다.
    link: Option<HoverLink>,
    /// 마우스의 마지막 위치와 링크 키가 눌려 있는지. 링크 키만 누르거나 떼도 링크를 다시 정하는 데 쓴다.
    pointer: Option<(Pixels, Pixels)>,
    link_key_down: bool,
    /// 경로가 파일인지 확인한 결과(확인한 시각, 파일 여부). 확인은 작업 스레드에서 하고 창은 결과만 쓴다.
    file_checks: HashMap<String, (Instant, bool)>,
    /// 지금 확인 중인 경로.
    checks_in_flight: HashSet<String>,
    /// 파일 경로를 붙여 넣을 때 이 터미널의 셸이 읽는 모양(WSL이면 `/mnt/…`, Windows 셸이면 큰따옴표, 그 밖은 `\` 이스케이프).
    paste_place: PastePlace,
    /// 포커스·창 활성 변화를 듣는 구독. 보기가 살아 있는 동안 유지한다.
    _subscriptions: Vec<Subscription>,
}

/// 이 터미널로 글자가 나갔다(키·입력 방식·붙여넣기 어느 경로든). 창이 탭 줄 초점을 거두는 데 쓴다.
///
/// 값은 사용자가 넣은 입력의 종류다(기다리는 터미널에 답했는지 가린다). 앱이 스스로 넣은 글과 Enter면 None이다.
/// 조합 글자는 PTY로 나가기 전, 조합이 시작될 때 `Other`로 한 번 알린다.
pub struct Typed(pub Option<InputKind>);

/// 경로 없는 클립보드 그림을 이 터미널에 붙여 넣으려 한다. 창이 쓰기 길로 저장한 뒤 경로를 붙여 넣는다.
pub struct PasteImage {
    pub kind: ImageKind,
    pub bytes: Vec<u8>,
}

/// 제어 문자가 든 경로라 붙이지 않았다. 창이 상태 줄에 알린다.
pub struct PasteRefused;

/// 사용자가 고른 글자를 이 보기가 클립보드에 썼다(끌기 뒤 복사·전체 선택·복사 키·메뉴). 창이 상태 줄에 알린다.
/// 프로그램이 요청한 클립보드 쓰기에는 보내지 않는다.
pub struct Copied {
    /// 상태 줄에 보일 안내 문장(`Copied 3 characters` 꼴).
    pub notice: String,
}

impl EventEmitter<OpenLink> for TerminalView {}
impl EventEmitter<Typed> for TerminalView {}
impl EventEmitter<PasteImage> for TerminalView {}
impl EventEmitter<PasteRefused> for TerminalView {}
impl EventEmitter<Copied> for TerminalView {}

impl TerminalView {
    /// `cache`는 글리프 모양과 그리기 버퍼로, 같은 창의 터미널 보기들이 함께 쓴다(글꼴이 같으므로).
    /// `already_sent`는 키·포커스 이동으로 내보낸 조합 글자의 기억으로, 같은 창의 보기들이 함께 쥔다.
    pub fn new(
        grid: Arc<Grid>,
        cache: Rc<RefCell<GlyphCache>>,
        already_sent: SentComposition,
        paste_place: PastePlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut this = Self {
            grid: grid.clone(),
            focus,
            cache,
            info: Rc::new(RefCell::new(PaintInfo::default())),
            dragging: None,
            reported_button: None,
            reported_cell: None,
            ime: ImeState::new(already_sent),
            menu_at: None,
            link: None,
            pointer: None,
            link_key_down: false,
            file_checks: HashMap::new(),
            checks_in_flight: HashSet::new(),
            paste_place,
            _subscriptions: Vec::new(),
        };
        this._subscriptions = this.window_subscriptions(window, cx);
        // 출력이 들어오면(dirty) 다시 그린다. 보기가 사라지면(탭을 닫으면) 끝난다.
        cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor().timer(REFRESH_INTERVAL).await;
                let dirty = grid.shared.dirty.swap(false, Ordering::Relaxed);
                if view
                    .update(cx, |view, cx| {
                        // 프로그램이 OSC 52로 보낸 글자를 클립보드에 옮긴다.
                        let requested = view.grid.shared.clipboard.lock().unwrap().take();
                        if let Some(text) = requested {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }
                        if dirty {
                            // 출력이 글자를 바꿨으면 밑줄 자리도 다시 정한다.
                            view.refresh_link(cx);
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        this
    }

    /// 포커스가 다른 곳으로 가거나 창이 비활성이 되면 조합 글자를 확정하는 구독. 둘 다 `window`에 묶이므로 보기가 다른 창으로 옮겨 가면 다시 건다.
    fn window_subscriptions(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        vec![
            cx.on_blur(&self.focus, window, |view, _window, cx| view.flush_composition(cx)),
            cx.observe_window_activation(window, |view, window, cx| {
                if !window.is_window_active() {
                    view.flush_composition(cx);
                }
            }),
        ]
    }

    /// 이 보기를 다른 창으로 옮긴다: 새 창이 쥔 글리프 캐시와 조합 기억으로 바꾸고, 창에 묶인 구독을 `window`에 다시 건다.
    ///
    /// 터미널 세션과 격자는 창과 무관하므로 그대로다. 글리프 캐시는 창의 배율에 맞춰 잡히고 조합 기억은 창 하나에 하나여야 해서
    /// (한 창에서 내보낸 조합 글자의 뒤늦은 확정이 다른 창의 보기에 한 번 더 나가면 안 된다) 창마다 따로 쥔다. 조합 중이던 글자는
    /// 옮기기 전에 확정해 PTY로 보낸다.
    pub fn rehome(
        &mut self,
        cache: Rc<RefCell<GlyphCache>>,
        already_sent: SentComposition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.flush_composition(cx);
        self.cache = cache;
        self.ime = ImeState::new(already_sent);
        self.dragging = None;
        self.reported_button = None;
        self.menu_at = None;
        self._subscriptions = self.window_subscriptions(window, cx);
        cx.notify();
    }

    /// 창 좌표를 보이는 화면의 (열, 줄, 칸의 왼쪽/오른쪽 절반)으로 바꾼다. 화면 밖 좌표는 가장자리 칸으로 붙인다.
    fn screen_cell(
        &self,
        x: Pixels,
        y: Pixels,
    ) -> (usize, i32, Side) {
        let info = *self.info.borrow();
        let dx = f32::from(x) - info.origin_x;
        let dy = f32::from(y) - info.origin_y;
        let col = ((dx / info.cell_w).floor().max(0.0) as usize).min(info.cols.saturating_sub(1) as usize);
        let row = ((dy / info.cell_h).floor().max(0.0) as i32).min(info.rows as i32 - 1).max(0);
        let side = if (dx - col as f32 * info.cell_w) < info.cell_w / 2.0 { Side::Left } else { Side::Right };
        (col, row, side)
    }

    /// 창 좌표를 (격자 칸, 칸의 왼쪽/오른쪽 절반)으로 바꾼다. 스크롤한 만큼 보정한다.
    fn cell_at(
        &self,
        x: Pixels,
        y: Pixels,
    ) -> (GridPoint, Side) {
        let (col, row, side) = self.screen_cell(x, y);
        let display_offset = self.grid.term.lock().grid().display_offset() as i32;
        (GridPoint::new(Line(row - display_offset), Column(col)), side)
    }

    /// 프로그램이 켠 마우스 보고 모드 그대로. 프로그램에 누름을 알린 단추의 끌기·뗌은 수정키와 무관하게 이 모드로 보낸다.
    fn program_mouse_modes(&self) -> MouseModes {
        let mode = *self.grid.term.lock().mode();
        MouseModes {
            click: mode.contains(TermMode::MOUSE_REPORT_CLICK),
            drag: mode.contains(TermMode::MOUSE_DRAG),
            motion: mode.contains(TermMode::MOUSE_MOTION),
            sgr: mode.contains(TermMode::SGR_MOUSE),
            utf8: mode.contains(TermMode::UTF8_MOUSE),
        }
    }

    /// 새 조작(누름·휠·단추 없는 움직임)에 쓸 마우스 보고 모드. 다음 경우는 터미널 자체의 선택·스크롤로 쓰므로 모두 꺼진 것으로 본다.
    /// - Shift·Option(Alt)을 누른 조작.
    /// - 스크롤백을 올려 보는 중. 보이는 글자가 프로그램의 화면이 아니라서, 휠은 스크롤백을 움직이고 맨 아래로 돌아오면 다시 프로그램에 간다.
    fn mouse_modes(
        &self,
        modifiers: &gpui_kit::Modifiers,
    ) -> MouseModes {
        let scrolled_back = self.grid.term.lock().grid().display_offset() > 0;
        let mut modes = self.program_mouse_modes();
        if forces_selection(modifiers.shift, modifiers.alt) || scrolled_back {
            modes = MouseModes::default();
        }
        modes
    }

    /// 마우스 조작 하나를 `modes`에 따라 프로그램에 알린다. 그 모드가 알리지 않는 조작이면 아무것도 보내지 않고 false다.
    /// 보고는 글자 입력이 아니므로 선택과 고른 글자를 지우지 않는다.
    fn report_mouse(
        &mut self,
        button: ReportButton,
        action: ReportAction,
        x: Pixels,
        y: Pixels,
        modifiers: &gpui_kit::Modifiers,
        modes: MouseModes,
    ) -> bool {
        let (column, row, _) = self.screen_cell(x, y);
        let report = MouseReport {
            button,
            action,
            column,
            line: row as usize,
            shift: modifiers.shift,
            alt: modifiers.alt,
            control: modifiers.control,
        };
        let bytes = mouse_report_bytes(&report, modes);
        let sent = bytes.is_some();
        if let Some(bytes) = bytes {
            self.reported_cell = Some((column, row as usize));
            self.grid.report_mouse(bytes);
        }
        sent
    }

    /// 마우스 단추를 눌렀다. 마우스 보고 모드인 프로그램이면 누름을 알리고, 아니면 오른쪽 단추(macOS는 Ctrl+클릭도)일 때 우클릭 메뉴를 열고,
    /// 왼쪽 단추일 때 글자 선택을 시작한다. Shift·Option을 누르면 프로그램이 마우스를 받는 중이어도 메뉴·선택이다.
    /// 선택 단위는 연달아 누른 횟수가 정한다: 한 번은 글자, 두 번은 단어, 세 번은 줄이다(끌면 그 단위로 늘어난다).
    fn press_mouse(
        &mut self,
        button: MouseButton,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        // Shift·Option으로 터미널 선택을 강제할지는 누를 때만 정한다. 누름을 알렸으면 그 단추의 끌기·뗌은 끝까지 프로그램에 간다.
        let modes = self.mouse_modes(&event.modifiers);
        let reported = report_button(button).filter(|reported| {
            self.report_mouse(
                *reported,
                ReportAction::Press,
                event.position.x,
                event.position.y,
                &event.modifiers,
                modes,
            )
        });
        let opens_menu = opens_terminal_menu(
            button == MouseButton::Right,
            button == MouseButton::Left && event.modifiers.control,
            ShortcutScheme::NATIVE,
        );
        if reported.is_some() {
            self.reported_button = reported;
        } else if opens_menu {
            self.menu_at = Some(event.position);
        } else if button == MouseButton::Left {
            let (point, side) = self.cell_at(event.position.x, event.position.y);
            let kind = match selection_unit(event.click_count) {
                SelectionUnit::Character => SelectionType::Simple,
                SelectionUnit::Word => SelectionType::Semantic,
                SelectionUnit::Line => SelectionType::Lines,
            };
            let selection = Selection::new(kind, point, side);
            self.grid.select(selection.clone());
            self.dragging = Some(selection);
        }
        cx.notify();
    }

    /// 마우스 단추를 뗐다(터미널 밖에서 떼도 온다). 프로그램에 누름을 알렸던 단추면 뗌을 알리고, 왼쪽 단추면 끌어 고르던 선택을 끝낸다.
    fn release_mouse(
        &mut self,
        event: &MouseUpEvent,
        cx: &mut Context<Self>,
    ) {
        let button = report_button(event.button);
        if button.is_some() && button == self.reported_button {
            self.reported_button = None;
            if let Some(button) = button {
                let modes = self.program_mouse_modes();
                self.report_mouse(
                    button,
                    ReportAction::Release,
                    event.position.x,
                    event.position.y,
                    &event.modifiers,
                    modes,
                );
            }
        }
        if event.button == MouseButton::Left {
            self.finish_selection(cx);
        }
    }

    /// 마우스 아래 글자가 웹 주소이거나 실제 파일을 가리키는 경로이고 링크 키가 눌려 있으면 링크로 정하고, 아니면 링크를 지운다.
    /// 웹 주소는 바로 링크가 된다. 파일 여부는 작업 스레드에서 확인한다 — 확인 결과가 오기 전에는 링크가 없고, 오면 다시 이 함수가 불려 밑줄이 생긴다.
    fn refresh_link(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        let before = self.link.as_ref().map(|link| (link.row, link.columns.clone()));
        let mut found: Option<HoverLink> = None;
        if let (true, Some((x, y))) = (self.link_key_down, self.pointer) {
            let (point, _) = self.cell_at(x, y);
            let row = point.line.0 + self.grid.term.lock().grid().display_offset() as i32;
            let (text, columns) = self.grid.row_cells(row);
            let urls = urls_in_row(&text, &columns);
            let links = links_in_row(&text, &columns);
            let target = link_at(&links, point.column.0).and_then(|link| {
                target_of(link, terminal_cwd(&self.grid).as_deref(), home_folder().as_deref())
                    .map(|target| (link.columns.clone(), target))
            });
            // 주소와 경로는 같은 글자에서 함께 찾아지지 않는다(주소가 든 글자는 경로가 아니다).
            if let Some(url) = url_at(&urls, point.column.0) {
                found = Some(HoverLink { row, columns: url.columns.clone(), target: LinkTarget::Url(url.url.clone()) });
            } else if let Some((columns, target)) = target {
                match self.file_checks.get(&target.path) {
                    Some((at, is_file)) if at.elapsed() < link_check::TTL => {
                        if *is_file {
                            found = Some(HoverLink { row, columns, target: LinkTarget::File(target) });
                        }
                    }
                    _ => self.check_file(target.path, cx),
                }
            }
        }
        self.link = found;
        if before != self.link.as_ref().map(|link| (link.row, link.columns.clone())) {
            cx.notify();
        }
    }

    /// 지금 화면에서 실제 파일을 가리키는 경로 링크를 화면 순서로 돌려준다(자동 점검용). 파일인지는 올려 보기와 같은 확인 기억(`file_checks`)만 읽고,
    /// 아직 확인하지 않았거나 기억이 낡은 경로는 작업 스레드에서 확인을 시작한다 — 창 스레드가 파일 시스템을 읽지 않는다.
    #[cfg(feature = "automation")]
    pub fn checked_targets(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Vec<Target> {
        let mut found = Vec::new();
        for target in crate::terminal_link::screen_targets(&self.grid) {
            match self.file_checks.get(&target.path).copied() {
                Some((at, is_file)) => {
                    if at.elapsed() >= link_check::TTL {
                        self.check_file(target.path.clone(), cx);
                    }
                    if is_file {
                        found.push(target);
                    }
                }
                None => self.check_file(target.path.clone(), cx),
            }
        }
        found
    }

    /// 경로가 파일인지 작업 스레드에서 확인하고 결과를 기억한 뒤 링크를 다시 정한다. 같은 경로를 이미 확인 중이면 새로 시작하지 않는다.
    fn check_file(
        &mut self,
        path: String,
        cx: &mut Context<Self>,
    ) {
        if self.checks_in_flight.insert(path.clone()) {
            cx.spawn(async move |view, cx| {
                let asked = path.clone();
                let exists = cx.background_executor().spawn(async move { is_file(&asked) }).await;
                let _ = view.update(cx, |view, cx| {
                    view.checks_in_flight.remove(&path);
                    if view.file_checks.len() > link_check::LIMIT {
                        view.file_checks.clear();
                    }
                    view.file_checks.insert(path, (Instant::now(), exists));
                    view.refresh_link(cx);
                });
            })
            .detach();
        }
    }

    fn on_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        // 비라틴 배열의 글자 키는 같은 자리의 영문 이름으로 바꿔 단축키·클립보드 키를 맞춘다.
        let key_name = crate::platform_keys::shortcut_key(&keystroke.key);
        let input = KeyInput {
            key: key_name.as_str(),
            key_char: keystroke.key_char.as_deref(),
            control: keystroke.modifiers.control,
            shift: keystroke.modifiers.shift,
            alt: keystroke.modifiers.alt,
            command: keystroke.modifiers.platform,
        };
        let scheme = ShortcutScheme::NATIVE;
        // Windows·Linux: Ctrl+C는 선택한 글자가 있을 때만 복사이고 없으면 셸의 ^C다. Ctrl+V는 붙여넣기다. Ctrl+Shift+C는 분할 키라 복사가 아니다.
        // macOS: Cmd+C는 선택한 글자가 있을 때만 복사(없으면 아무 일 없음)이고 Cmd+V는 붙여넣기다. Ctrl+C는 항상 셸의 ^C다.
        // 복사할 글자는 화면에 강조된 선택이다. macOS는 화면 프로그램이 다시 그려 강조가 사라졌으면 마지막 끌기를 끝낸 순간에 고른 글자도 복사한다.
        // Windows·Linux는 보이는 강조가 있을 때만 Ctrl+C가 복사다 — 보이지 않는 글자 때문에 셸의 ^C가 막히면 안 된다.
        let selected = self.copy_source();
        let clipboard = clipboard_key(&input, selected.is_some(), scheme);
        // 메뉴가 열린 채 키를 누르면 메뉴를 닫는다. Escape는 메뉴만 닫고 셸에 보내지 않는다.
        let closed_menu = self.menu_at.take().is_some();
        if closed_menu {
            cx.notify();
        }
        let escape_closed_menu = closed_menu && keystroke.key == "escape";
        // 전체 선택·지우기·스크롤백 이동 키처럼 터미널 보기가 스스로 처리하는 키는 셸·프로그램에 보내지 않는다.
        // Windows·Linux는 Ctrl+Shift+A·Ctrl+Shift+K(평 Ctrl+A·Ctrl+K는 셸의 키), macOS는 Cmd+A·Cmd+K다.
        let alt_screen = self.grid.term.lock().mode().contains(TermMode::ALT_SCREEN);
        let action = terminal_action(&input, alt_screen, scheme);
        if escape_closed_menu {
            cx.stop_propagation();
        } else if let Some(action) = action {
            self.run_action(action, cx);
            cx.stop_propagation();
        } else if clipboard == Some(ClipboardKey::Copy) {
            if let Some(text) = selected {
                self.copy_selection(text, cx);
            }
        } else if clipboard == Some(ClipboardKey::Paste) {
            self.paste_clipboard(cx);
        } else {
            let app_cursor = self.grid.term.lock().mode().contains(TermMode::APP_CURSOR);
            // 글자를 만드는 키(Ctrl·Alt 없이 누른 글자, AltGr 조합, macOS의 Option 조합)는 여기서 보내지 않는다.
            // 같은 글자가 입력 방식(IME) 경로로 한 번 더 오므로, 그쪽이 보내야 두 번 나가지 않는다.
            let makes_text = makes_text(&input, event.prefer_character_input, scheme);
            #[cfg(feature = "automation")]
            crate::automation::event(&format!(
                "key {:?} char={:?} text_path={makes_text} marked={:?}",
                keystroke.key,
                keystroke.key_char,
                self.ime.marked()
            ));
            if !makes_text {
                let key_bytes = terminal_key_bytes(&input, app_cursor, scheme);
                let plan = self.ime.plan_key(keystroke.key.as_str(), key_bytes.is_some());
                let mut bytes = plan.flushed;
                let n_composed_bytes = bytes.len();
                if plan.send_key {
                    bytes.extend(key_bytes.unwrap_or_default());
                }
                if !bytes.is_empty() {
                    let (composed, key) = bytes.split_at(n_composed_bytes);
                    let input = key_input_kind(composed, key);
                    self.send_input(bytes, Some(input), cx);
                    // 글자 없는 키는 입력 방식 경로로 한 번 더 오지 않게 여기서 끝낸다.
                    cx.stop_propagation();
                }
            }
        }
    }

    /// 복사 키·메뉴의 `Copy`가 복사할 글자. 없으면 None이라 `Copy`가 꺼진다.
    /// 화면에 강조된 선택이다. macOS는 화면 프로그램이 다시 그려 강조가 사라졌으면 마지막 끌기를 끝낸 순간에 고른 글자도 복사한다.
    /// Windows·Linux는 보이는 강조가 있을 때만 Ctrl+C가 복사다 — 보이지 않는 글자 때문에 셸의 ^C가 막히면 안 된다.
    fn copy_source(&self) -> Option<String> {
        match ShortcutScheme::NATIVE {
            ShortcutScheme::Command => self.grid.copy_text(),
            ShortcutScheme::Ctrl => self.grid.shown_text(),
        }
    }

    /// 터미널 보기가 스스로 처리하는 조작(키나 우클릭 메뉴에서 온 것)을 한다.
    fn run_action(
        &mut self,
        action: TerminalAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            TerminalAction::Copy => {
                if let Some(text) = self.copy_source() {
                    self.copy_selection(text, cx);
                }
            }
            TerminalAction::Paste => self.paste_clipboard(cx),
            TerminalAction::SelectAll => self.select_all(cx),
            TerminalAction::Clear => self.clear(),
            TerminalAction::ScrollPageUp => self.scroll(Scroll::PageUp),
            TerminalAction::ScrollPageDown => self.scroll(Scroll::PageDown),
            TerminalAction::ScrollToTop => self.scroll(Scroll::Top),
            TerminalAction::ScrollToBottom => self.scroll(Scroll::Bottom),
        }
        // 보이는 글자가 바뀌었을 수 있으니 밑줄 자리도 다시 정한다.
        self.refresh_link(cx);
        cx.notify();
    }

    /// 우클릭 메뉴를 닫는다.
    fn close_menu(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        if self.menu_at.take().is_some() {
            cx.notify();
        }
    }

    /// 우클릭 메뉴 판: `Copy`·`Paste`·`Select All`·`Clear`와 같은 일의 키. 모양은 Work 목록 메뉴와 같다.
    /// 판 바깥을 누르면(오른쪽 단추 포함) 닫히고, 꺼진 항목(복사할 글자가 없을 때의 `Copy`)은 흐리게 보이고 눌리지 않는다.
    fn menu_panel(
        &self,
        at: gpui_kit::Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let palette = crate::look::colors();
        let items = terminal_menu_items(self.copy_source().is_some(), ShortcutScheme::NATIVE);
        let mut panel = div()
            .id("terminal-menu")
            .min_w(zpx(menu_size::MIN_WIDTH))
            .p(zpx(menu_size::PADDING))
            .flex()
            .flex_col()
            .rounded(zpx(menu_size::RADIUS))
            .border_1()
            .border_color(hsla(palette.popup_border))
            .bg(hsla(palette.popup_bg))
            .text_size(zpx(menu_size::FONT_SIZE))
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _event: &MouseDownEvent, _window, cx| this.close_menu(cx)));
        for (index, item) in items.into_iter().enumerate() {
            let action = item.action;
            let color = if item.enabled { palette.fg_strong } else { palette.fg_muted };
            let mut row = div()
                .id(("terminal-menu-item", index))
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(menu_size::ITEM_GAP))
                .px(zpx(menu_size::ITEM_PADDING_X))
                .py(zpx(menu_size::ITEM_PADDING_Y))
                .rounded(zpx(menu_size::ITEM_RADIUS))
                .text_color(hsla(color))
                .child(div().flex_1().min_w_0().truncate().child(item.label))
                .child(
                    div()
                        .flex_none()
                        .text_size(zpx(menu_size::ITEM_META_SIZE))
                        .text_color(hsla(palette.fg_muted))
                        .child(item.keys),
                );
            if item.enabled {
                row = row.cursor_pointer().hover(move |style| style.bg(hsla(palette.selected_bg))).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _event: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        this.menu_at = None;
                        this.run_action(action, cx);
                    }),
                );
            }
            panel = panel.child(row);
        }
        deferred(anchored().position(at).snap_to_window().child(panel)).into_any_element()
    }

    /// 스크롤백을 움직인다.
    fn scroll(
        &mut self,
        scroll: Scroll,
    ) {
        self.grid.term.lock().scroll_display(scroll);
    }

    /// 스크롤백과 화면의 글자 전체를 고른다. 끌어 고른 것과 같아서, 설정 `copy on selection`이 켜져 있으면 바로 복사한다.
    fn select_all(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        self.dragging = None;
        let selected = self.grid.select_all();
        if let Some(text) = copy_on_selection_text(crate::look::copy_on_selection(), true, selected) {
            self.copy_selection(text, cx);
        }
    }

    /// 스크롤백과 화면을 비운다. 커서가 있는 줄(프롬프트)은 맨 위로 올려 남긴다.
    fn clear(&mut self) {
        self.dragging = None;
        self.grid.clear();
    }

    /// 붙여넣기를 감싸서 보내야 하는가. 터미널 모드가 켜져 있거나, 재생 앞이 잘린 에이전트 터미널이면 그렇다(`is_paste_wrapped`).
    ///
    /// 오래 쓴 에이전트 터미널은 시작 때 켠 감싸기가 재생에서 빠져 모드가 꺼져 보일 수 있다. 감싸지 않으면 여러 줄 글이 줄마다 실행된다.
    pub fn is_paste_wrapped(&self) -> bool {
        let mode_on = self.grid.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        let is_replay_cut = self.grid.shared.replay_cut.load(Ordering::Relaxed);
        let program = self.grid.shared.state.lock().unwrap().as_ref().and_then(|state| state.program.clone());
        is_paste_wrapped(mode_on, is_replay_cut, program.as_deref())
    }

    /// 프로그램이 붙여넣기 감싸기를 켰는지에 맞춰 만든 글을 붙여 넣는다. 만든 글이 비면 붙이지 않고 false다.
    ///
    /// 감싸기가 꺼져 있으면 글의 줄바꿈이 Enter로 간다. 글을 다듬는 때와 보내는 때 사이에 프로그램이 감싸기를 바꿔도
    /// 어긋나지 않도록 한 번 읽은 값을 둘 다에 쓴다.
    pub fn paste_prepared(
        &mut self,
        prepare: impl FnOnce(bool) -> String,
        cx: &mut Context<Self>,
    ) -> bool {
        let bracketed = self.is_paste_wrapped();
        let text = prepare(bracketed);
        if !text.is_empty() {
            self.send(paste_bytes(&text, bracketed), cx);
        }
        !text.is_empty()
    }

    /// 터미널에 Enter(`\r`)를 보낸다. 브래킷 붙여넣기 뒤 자동 실행에 쓴다.
    pub fn send_enter(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        self.send(b"\r".to_vec(), cx);
    }

    /// 글자를 터미널에 붙여 넣는다(프로그램이 붙여넣기 감싸기를 켰으면 감싼다). 입력이 있었으니 선택은 풀리고 화면은 맨 아래로 돌아온다.
    pub fn paste_text(
        &mut self,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let bracketed = self.is_paste_wrapped();
        // 붙여넣은 글의 끝 줄바꿈은 사용자가 누른 Enter가 아니다.
        self.send_input(paste_bytes(text, bracketed), Some(InputKind::Other), cx);
    }

    /// Ctrl+V: 클립보드에 글자가 있으면 글자를, 없고 파일이 있으면 그 경로를, 그림만 있으면 저장한 그림의 경로를 붙여 넣는다.
    pub fn paste_clipboard(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        let item = read_clipboard(cx);
        match item.as_ref().and_then(text_of) {
            Some(text) => self.paste_text(&text, cx),
            None => match incoming_of(&item.as_ref().map(parts_of).unwrap_or_default()) {
                Some(Incoming::Paths(paths)) => self.paste_paths(&paths, cx),
                Some(Incoming::Image { kind, bytes }) => self.paste_image(kind, bytes, cx),
                None => {}
            },
        }
    }

    /// 파일 경로를 이 터미널의 셸이 읽는 모양으로 바꿔 붙여 넣는다. 뒤에 빈칸을 두어 이어서 입력하는 글자가 경로에 붙지 않게 한다.
    pub fn paste_paths(
        &mut self,
        paths: &[String],
        cx: &mut Context<Self>,
    ) {
        if !paths.is_empty() {
            match paste_path_text(paths, self.paste_place) {
                Some(text) => self.paste_text(&format!("{text} "), cx),
                // 제어 문자가 든 경로는 붙이지 않고 창이 상태 줄에 알린다.
                None => cx.emit(PasteRefused),
            }
        }
    }

    /// 경로 없는 클립보드 그림은 창이 쓰기 길로 `pasted-images`에 저장한 뒤 그 경로를 이 터미널에 붙여 넣는다(디스크 쓰기는 한 길로만 한다).
    fn paste_image(
        &mut self,
        kind: ImageKind,
        bytes: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        cx.emit(PasteImage { kind, bytes });
    }

    /// 끌어 고르던 선택을 끝낸다. 끌던 중이었으면 한 번만 복사한다(설정 `copy on selection`이 켜져 있을 때).
    fn finish_selection(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        let dragged = self.dragging.take();
        let was_selecting = dragged.is_some();
        // 끈 범위의 지금 글자를 고른 글자로 쥔다. 이후 다시 그리기로 강조가 사라져도 macOS Cmd+C가 이 글자를 복사한다.
        let selected = dragged.and_then(|selection| self.grid.pick(selection));
        if let Some(text) = copy_on_selection_text(crate::look::copy_on_selection(), was_selecting, selected) {
            self.copy_selection(text, cx);
        }
    }

    /// 사용자가 고른 글자를 클립보드에 쓰고, 복사했다는 사실을 창에 알린다(`Copied`).
    fn copy_selection(
        &mut self,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let notice = copied_notice_text(&text);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        cx.emit(Copied { notice });
    }

    /// PTY로 바이트를 보낸다. 입력이 있으면 스크롤백을 보던 화면이 맨 아래로 돌아온다.
    fn send(
        &mut self,
        bytes: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        self.send_input(bytes, None, cx);
    }

    /// `send`와 같고, 사용자가 넣은 입력이면 그 종류를 함께 알린다.
    fn send_input(
        &mut self,
        bytes: Vec<u8>,
        input: Option<InputKind>,
        cx: &mut Context<Self>,
    ) {
        self.grid.term.lock().scroll_display(Scroll::Bottom);
        self.grid.input(bytes);
        cx.emit(Typed(input));
        cx.notify();
    }

    /// 우클릭 메뉴가 열려 있는지.
    pub(crate) fn is_menu_open(&self) -> bool {
        self.menu_at.is_some()
    }

    /// 한글 같은 조합 중인 글자가 화면에 표시되어 있는가. 조합 중에 Enter를 보내면 조합이 깨진다.
    pub fn is_composing(&self) -> bool {
        self.ime.marked().is_some_and(|text| !text.is_empty())
    }
    /// 조합 중인 글자를 확정으로 보낸다. 포커스가 떠나거나 입력 방식이 조합을 그대로 두라고 할 때 쓴다.
    pub(crate) fn flush_composition(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        let bytes = self.ime.flush();
        #[cfg(feature = "automation")]
        crate::automation::event(&format!("ime flush -> {} bytes", bytes.len()));
        if !bytes.is_empty() {
            self.send_input(bytes, Some(InputKind::Other), cx);
        }
        cx.notify();
    }
}

/// 프로그램에 알릴 수 있는 마우스 단추. 뒤로·앞으로 같은 단추는 알리지 않는다.
fn report_button(button: MouseButton) -> Option<ReportButton> {
    match button {
        MouseButton::Left => Some(ReportButton::Left),
        MouseButton::Middle => Some(ReportButton::Middle),
        MouseButton::Right => Some(ReportButton::Right),
        _ => None,
    }
}

/// 파일 경로 링크를 여는 수식 키가 눌렸는지. Windows·Linux는 Ctrl이고, macOS는 Cmd다(Ctrl+클릭은 macOS에서 오른쪽 클릭이다).
fn link_key(modifiers: &gpui_kit::Modifiers) -> bool {
    match ShortcutScheme::NATIVE {
        ShortcutScheme::Ctrl => modifiers.control,
        ShortcutScheme::Command => modifiers.platform,
    }
}

/// UTF-16 단위 범위를 글자 범위로 바꿔 `text`에서 잘라 낸다. 범위가 글자 길이를 넘으면 잘라 맞춘다.
fn slice_utf16(
    text: &str,
    range: &Range<usize>,
) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let end = range.end.min(units.len());
    let start = range.start.min(end);
    String::from_utf16_lossy(&units[start..end])
}

/// 터미널 보기가 입력 방식(IME)에서 받는 글자 경로. 조합 중 글자는 `ime`에 두고, 확정 때만 PTY로 보낸다.
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let marked = self.ime.marked()?;
        let n_units = marked.encode_utf16().count();
        *adjusted_range = Some(range.start.min(n_units)..range.end.min(n_units));
        Some(slice_utf16(marked, &range))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let caret = self.ime.caret_utf16();
        Some(UTF16Selection { range: caret..caret, reversed: false })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.ime.marked().map(|text| 0..text.encode_utf16().count())
    }

    fn unmark_text(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.flush_composition(cx);
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bytes = self.ime.commit(text);
        #[cfg(feature = "automation")]
        crate::automation::event(&format!("ime commit {text:?} -> {} bytes", bytes.len()));
        if !bytes.is_empty() {
            let input = InputKind::of(&bytes);
            self.send_input(bytes, Some(input), cx);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(feature = "automation")]
        crate::automation::event(&format!("ime mark {new_text:?}"));
        let was_composing = self.is_composing();
        self.ime.mark(new_text, new_selected_range);
        if !was_composing && self.is_composing() {
            cx.emit(Typed(Some(InputKind::Other)));
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // 커서 칸에서 조합 글자의 앞부분이 차지한 칸만큼 오른쪽 칸을 돌려준다. 후보창이 그 옆에 뜬다.
        let info = *self.info.borrow();
        let (row, col) = {
            let term = self.grid.term.lock();
            let cursor = term.grid().cursor.point;
            (cursor.line.0 + term.grid().display_offset() as i32, cursor.column.0)
        };
        let n_before = self.ime.marked().map_or(0, |text| cells_before(text, range_utf16.start));
        let x = info.origin_x + (col + n_before) as f32 * info.cell_w;
        let y = info.origin_y + row as f32 * info.cell_h;
        Some(Bounds::new(point(px(x), px(y)), size(px(info.cell_w), px(info.cell_h))))
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui_kit::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Focusable for TerminalView {
    fn focus_handle(
        &self,
        _cx: &App,
    ) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TerminalView {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // 끄는 중에 화면 프로그램이 줄을 지워 격자의 선택이 사라졌으면 끈 범위를 다시 놓아 강조가 깜박이지 않게 한다.
        // 격자에 살아 있으면 출력에 밀려 옮겨진 그 선택을 사본으로 받는다.
        if let Some(kept) = self.dragging.take() {
            self.dragging = Some(self.grid.hold_selection(kept));
        }
        let inputs = PaintInputs {
            grid: self.grid.clone(),
            cache: self.cache.clone(),
            info: self.info.clone(),
            focused: self.focus.is_focused(window),
            marked: self.ime.marked().map(str::to_string),
            link: self.link.as_ref().map(|link| (link.row, link.columns.clone())),
        };
        let over_link = self.link.is_some();
        let menu = self.menu_at.map(|at| self.menu_panel(at, cx));
        let view = cx.entity();
        let focus = self.focus.clone();
        let area = div()
            .id("terminal-area")
            .size_full()
            .px(zpx(terminal_size::PADDING_X))
            .py(zpx(terminal_size::PADDING_Y))
            .bg(hsla(default_bg()))
            .track_focus(&self.focus)
            .key_context("Terminal")
            .on_key_down(cx.listener(Self::on_key))
            // 탐색기에서 끌어 온 파일은 이 터미널에 경로로 붙여 넣는다(포커스도 이 터미널로 온다).
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, window, cx| {
                window.focus(&this.focus, cx);
                let paths: Vec<String> =
                    dropped.paths().iter().map(|path| path.to_string_lossy().to_string()).collect();
                this.paste_paths(&paths, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    // 링크 키(Windows·Linux Ctrl, macOS Cmd)+클릭이 파일 경로 위면 그 파일을 열고, 웹 주소 위면 기본 브라우저로 연다.
                    // 그 밖의 클릭은 글자 선택을 시작한다.
                    let opened =
                        this.link.as_ref().filter(|_| link_key(&event.modifiers)).map(|link| link.target.clone());
                    // 마우스 보고 모드인 프로그램(Claude Code·vim 등)에는 누름을 알린다. Shift·Option을 누르면 그래도 글자 선택이다.
                    if let Some(target) = opened {
                        match target {
                            LinkTarget::File(target) => cx.emit(OpenLink { target }),
                            LinkTarget::Url(url) => cx.open_url(&url),
                        }
                        cx.notify();
                    } else {
                        this.press_mouse(MouseButton::Left, event, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    this.press_mouse(MouseButton::Middle, event, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    this.press_mouse(MouseButton::Right, event, cx)
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                if let Some(kept) = this.dragging.take() {
                    let (point, side) = this.cell_at(event.position.x, event.position.y);
                    // 격자에 살아 있는 선택(출력에 밀리면 함께 옮겨짐)을 늘리고, 화면 프로그램이 줄을 지워 버렸으면 사본을 다시 놓고 늘린다.
                    this.dragging = Some(this.grid.drag_selection(kept, point, side));
                    cx.notify();
                } else {
                    // 프로그램에 누름을 알린 단추를 끄는 중이면 끌기를, 단추 없이 움직이면 움직임을 알린다(모드가 알리는 것만). 같은 칸 안의 움직임은 건너뛴다.
                    let (column, row, _) = this.screen_cell(event.position.x, event.position.y);
                    if this.reported_cell != Some((column, row as usize)) {
                        // 누름을 알린 단추의 끌기는 수정키와 무관하게 보내고, 단추 없는 움직임은 새 조작처럼 수정키·스크롤백 보기를 따진다.
                        let (button, modes) = match this.reported_button {
                            Some(button) => (button, this.program_mouse_modes()),
                            None => (ReportButton::None, this.mouse_modes(&event.modifiers)),
                        };
                        this.report_mouse(
                            button,
                            ReportAction::Motion,
                            event.position.x,
                            event.position.y,
                            &event.modifiers,
                            modes,
                        );
                    }
                }
                this.pointer = Some((event.position.x, event.position.y));
                this.link_key_down = link_key(&event.modifiers);
                this.refresh_link(cx);
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                // 마우스가 터미널 밖으로 나가면 옛 위치의 밑줄·손가락 커서를 지운다.
                if !*hovered {
                    this.pointer = None;
                    this.refresh_link(cx);
                }
            }))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _window, cx| {
                this.link_key_down = link_key(&event.modifiers);
                this.refresh_link(cx);
            }))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _window, cx| {
                let cell_h = this.info.borrow().cell_h.max(1.0);
                let dy = f32::from(event.delta.pixel_delta(px(cell_h)).y);
                let n_lines = (dy / cell_h).round() as i32;
                // 휠은 마우스 보고 모드인 프로그램에는 휠 단추로 알리고, 마우스를 받지 않는 대체 화면 프로그램(less 등)에는 화살표 키로 보내고,
                // 그 밖에는 스크롤백을 움직인다(alacritty와 같다). Shift·Option을 누르거나 스크롤백을 올려 보는 중이면 스크롤백이다.
                let mode = *this.grid.term.lock().mode();
                let modes = this.mouse_modes(&event.modifiers);
                let forced = forces_selection(event.modifiers.shift, event.modifiers.alt);
                if n_lines != 0 && modes.reporting() {
                    let button = if n_lines > 0 { ReportButton::WheelUp } else { ReportButton::WheelDown };
                    for _ in 0..n_lines.unsigned_abs() {
                        this.report_mouse(
                            button,
                            ReportAction::Press,
                            event.position.x,
                            event.position.y,
                            &event.modifiers,
                            modes,
                        );
                    }
                } else if n_lines != 0 && !forced && mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
                    this.grid.input(alternate_scroll_bytes(n_lines, mode.contains(TermMode::APP_CURSOR)));
                } else if n_lines != 0 {
                    this.grid.term.lock().scroll_display(Scroll::Delta(n_lines));
                    this.refresh_link(cx);
                    cx.notify();
                }
            }))
            .child(
                canvas(
                    |bounds, _window, _cx| bounds,
                    move |_bounds, bounds: Bounds<Pixels>, window, cx| {
                        // 그리는 사이에 입력 방식 경로를 이 보기에 연결한다(포커스가 있을 때만 글자를 받는다).
                        window.handle_input(&focus, ElementInputHandler::new(bounds, view.clone()), cx);
                        // 버튼을 어디서 떼든(터미널 밖 포함) 끌어 고르던 선택이 끝난다. 프로그램에 누름을 알린 단추면 뗌을 알린다.
                        let ending = view.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
                            if phase == gpui_kit::DispatchPhase::Bubble {
                                ending.update(cx, |this, cx| this.release_mouse(event, cx));
                            }
                        });
                        paint_grid(&inputs, bounds, window, cx);
                    },
                )
                .size_full(),
            )
            .children(menu);
        if over_link { area.cursor_pointer() } else { area }
    }
}
