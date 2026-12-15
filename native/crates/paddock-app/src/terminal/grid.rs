//! 화면 격자(`Term`)와 그 입력·크기 변경 통로. 데몬에서 받은 바이트를 앱이 격자에 먹이고, 키 입력과 크기 변경은 데몬으로 보낸다.
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Processor, Rgb};
use paddock_protocol::message::TerminalState;

use crate::terminal::palette::{cursor_bg, default_bg, default_fg, indexed_rgb};

/// 터미널마다 보관하는 스크롤백 줄 수.
pub const SCROLLBACK_LINES: usize = 1000;

/// 셀 크기를 아직 모를 때 터미널 프로그램에 알리는 값(px). 첫 그리기 뒤 실제 값으로 바뀐다.
const INITIAL_CELL_SIZE: (u16, u16) = (8, 16);

/// 격자 크기(열·행)를 `Term`에 알리는 값.
struct GridSize {
    cols: usize,
    rows: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// 입력 바이트를 데몬으로 보내는 함수.
type InputFn = Arc<dyn Fn(Vec<u8>) + Send + Sync>;

/// 받는 스레드·그리는 스레드·입력 쪽이 함께 보는 격자 상태 표시.
#[derive(Default)]
pub struct Shared {
    /// 격자가 바뀌어 다시 그려야 한다.
    pub dirty: AtomicBool,
    /// 재생 중에는 격자가 만드는 응답(커서 위치 질의의 답 등)을 셸에 쓰지 않는다. 지난 질의에 다시 답하면 입력이 오염된다.
    pub replaying: AtomicBool,
    /// 셸이 끝났다.
    pub exited: AtomicBool,
    /// 데몬과의 연결이 끊겼다(셸이 끝난 경우 포함).
    pub disconnected: AtomicBool,
    /// 대체 화면(vim 등)이 켜진 채 재생을 마쳤다는 표시. 입력이 들어오면 내린다.
    pub replay_notice: AtomicBool,
    /// 마지막 재생이 링 용량까지 차서 앞이 잘렸다. 시작 때 켠 터미널 모드가 재생에서 빠졌을 수 있다는 뜻이다(재생이 끝날 때마다 다시 정한다. 재생을 먹는 동안은 이전 값을 그대로 둔다).
    pub replay_cut: AtomicBool,
    /// 다른 창(연결)이 이 터미널의 출력을 이어받아 이 연결로는 더 오지 않는다.
    pub detached: AtomicBool,
    /// 원격 기기가 이 터미널의 크기를 바꿨다. 이 창에 입력이 들어오면 원래 창 크기로 되돌린다.
    pub remote_resized: AtomicBool,
    /// 아직 답하지 못한 색 질의(번호와 응답 글자 만드는 함수). 격자를 처리하는 도중에는 격자 잠금을 쥐고 있어
    /// 프로그램이 바꾼 팔레트를 읽을 수 없으므로, 처리가 끝난 뒤 `Grid::answer_color_requests`가 답한다.
    color_requests: Mutex<Vec<(usize, ColorReply)>>,
    /// 셸이 끝났을 때 데몬이 알려 준 종료 코드 글자(코드를 모르면 `unknown`). 끝나지 않았으면 None이다.
    pub exit_code: Mutex<Option<String>>,
    /// 데몬이 알린 이 터미널의 폴더·앞쪽 프로그램·에이전트 활동. 아직 받지 못했으면 None이다.
    /// `finished`는 알림 사건이므로 여기에는 늘 거짓으로 남고, 사건은 `finished_pending`이 센다.
    pub state: Mutex<Option<TerminalState>>,
    /// `state`가 바뀔 때마다 오르는 번호. 창은 이 번호가 달라졌을 때만 목록을 다시 그린다.
    pub state_version: AtomicU32,
    /// 아직 처리하지 않은 완료 알림 수. 창이 꺼내 가며(0으로 되돌리며) 미확인 표시·소리를 정한다.
    pub finished_pending: AtomicU32,
    pub title: Mutex<String>,
    /// 프로그램이 클립보드에 쓰라고 보낸 글자(OSC 52, `ESC ] 52 ; c ; base64`). 아직 클립보드에 옮기지 않았으면 Some이다.
    /// Claude Code처럼 마우스를 직접 받는 프로그램은 화면 안에서 끌어 고른 글자를 이 요청으로 보낸다. 읽기 요청에는 답하지 않는다(격자 기본값).
    pub clipboard: Mutex<Option<String>>,
    /// 데몬에서 출력(재생 포함)을 마지막으로 받은 시각. 아직 받지 않았으면 None이다. 되살린 터미널이 프롬프트를 낸 때를 가리는 데 쓴다.
    pub last_output_at: Mutex<Option<std::time::Instant>>,
    input: Mutex<Option<InputFn>>,
    /// 마지막으로 알린 (열, 행, 셀 너비 px, 셀 높이 px).
    size: Mutex<(u16, u16, u16, u16)>,
    /// 이 창이 그릴 수 있는 최신 칸 크기(원격 크기 맞춤 뒤 입력이 오면 이 크기로 되돌린다).
    window_size: Mutex<(u16, u16, u16, u16)>,
}

/// 색 질의 응답을 글자로 만드는 함수(색을 받아 응답 글자를 돌려준다).
type ColorReply = Arc<dyn Fn(Rgb) -> String + Sync + Send + 'static>;

/// 프로그램이 색 질의(OSC 4·10·11·12)로 물은 번호의 앱 기본 색. 256은 글자색, 257은 배경색, 258은 커서색이다.
/// 프로그램이 그 번호의 색을 바꿔 두지 않았을 때의 답이다. 알 수 없는 번호는 글자색이다.
fn default_palette_rgb(index: usize) -> Rgb {
    let value = match index {
        0..=255 => indexed_rgb(index as u8),
        257 => default_bg(),
        258 => cursor_bg(),
        _ => default_fg(),
    };
    Rgb { r: (value >> 16) as u8, g: (value >> 8) as u8, b: value as u8 }
}

/// 격자가 만드는 이벤트(다시 그리기 요청, 제목, 터미널 질의의 응답, 종료)를 `Shared`에 반영한다.
#[derive(Clone)]
pub struct Proxy(pub Arc<Shared>);

impl EventListener for Proxy {
    fn send_event(
        &self,
        event: Event,
    ) {
        let shared = &self.0;
        match event {
            Event::Wakeup => shared.dirty.store(true, Ordering::Relaxed),
            Event::Title(title) => *shared.title.lock().unwrap() = title,
            Event::PtyWrite(text) => {
                if !shared.replaying.load(Ordering::Relaxed)
                    && let Some(input) = shared.input.lock().unwrap().as_ref()
                {
                    input(text.into_bytes());
                }
            }
            Event::ColorRequest(index, format) => {
                if !shared.replaying.load(Ordering::Relaxed) {
                    shared.color_requests.lock().unwrap().push((index, format));
                }
            }
            Event::TextAreaSizeRequest(format) => {
                if !shared.replaying.load(Ordering::Relaxed) {
                    let (cols, rows, cell_width, cell_height) = *shared.size.lock().unwrap();
                    let text = format(WindowSize { num_lines: rows, num_cols: cols, cell_width, cell_height });
                    if let Some(input) = shared.input.lock().unwrap().as_ref() {
                        input(text.into_bytes());
                    }
                }
            }
            Event::ClipboardStore(_, text) => {
                // 재생 중의 요청은 지난 일이라 클립보드를 덮지 않는다.
                if !shared.replaying.load(Ordering::Relaxed) && !text.is_empty() {
                    *shared.clipboard.lock().unwrap() = Some(text);
                    shared.dirty.store(true, Ordering::Relaxed);
                }
            }
            Event::Exit | Event::ChildExit(_) => {
                shared.exited.store(true, Ordering::Relaxed);
                shared.dirty.store(true, Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

/// 터미널 하나의 화면 격자와 그 입력·크기 통로.
pub struct Grid {
    pub term: Arc<FairMutex<Term<Proxy>>>,
    pub shared: Arc<Shared>,
    /// 마지막 끌기를 끝낸 순간에 고른 글자. 입력하면 지운다.
    /// 격자의 선택(`term.selection`)은 화면 프로그램이 그 줄을 지우면(ESC[2K 등) 사라지므로, 고른 글자는 따로 쥐어야 다시 그려진 뒤에도 복사할 수 있다.
    picked: Mutex<Option<String>>,
    resize_pty: Box<dyn Fn(u16, u16) + Send + Sync>,
}

impl Grid {
    /// `cols`x`rows` 격자를 만든다. `input`은 입력 바이트를 데몬으로 보내고, `resize_pty`는 새 열·행을 데몬에 알린다.
    pub fn new(
        cols: u16,
        rows: u16,
        input: impl Fn(Vec<u8>) + Send + Sync + 'static,
        resize_pty: impl Fn(u16, u16) + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared::default());
        *shared.size.lock().unwrap() = (cols, rows, INITIAL_CELL_SIZE.0, INITIAL_CELL_SIZE.1);
        *shared.window_size.lock().unwrap() = (cols, rows, INITIAL_CELL_SIZE.0, INITIAL_CELL_SIZE.1);
        *shared.input.lock().unwrap() = Some(Arc::new(input));
        let config = Config { scrolling_history: SCROLLBACK_LINES, ..Config::default() };
        let term = Term::new(config, &GridSize { cols: cols as usize, rows: rows as usize }, Proxy(shared.clone()));
        Self {
            term: Arc::new(FairMutex::new(term)),
            shared,
            picked: Mutex::new(None),
            resize_pty: Box::new(resize_pty),
        }
    }

    /// 사용자가 새로 고르기 시작한 선택을 격자에 놓는다. 지난 끌기에서 고른 글자는 버린다.
    pub fn select(
        &self,
        selection: Selection,
    ) {
        *self.picked.lock().unwrap() = None;
        self.term.lock().selection = Some(selection);
    }

    /// 끄는 중인 선택을 격자에 살려 두고 돌려준다. 보기는 돌려받은 선택을 사본으로 쥔다.
    ///
    /// 격자에 선택이 살아 있으면 그대로 쓴다 — 출력이 화면을 밀면 격자가 선택도 같은 글자 쪽으로 옮겨 두었다.
    /// 화면 프로그램이 줄을 지워(ESC[2K 등) 격자가 선택을 버렸을 때만 보기가 쥔 사본(`kept`)을 다시 놓는다.
    pub fn hold_selection(
        &self,
        kept: Selection,
    ) -> Selection {
        self.term.lock().selection.get_or_insert(kept).clone()
    }

    /// 끄는 중인 선택의 끝을 `point`로 옮기고 돌려준다. 선택은 `hold_selection`처럼 격자에 살아 있는 쪽을 늘린다.
    pub fn drag_selection(
        &self,
        kept: Selection,
        point: Point,
        side: Side,
    ) -> Selection {
        let mut term = self.term.lock();
        let selection = term.selection.get_or_insert(kept);
        selection.update(point, side);
        selection.clone()
    }

    /// 끌기를 끝낸다: 끈 범위가 덮는 지금 글자를 고른 글자로 쥐고 돌려준다. 고른 글자가 없으면(그냥 클릭) None이다.
    /// 범위는 `hold_selection`처럼 격자에 살아 있는 선택이고, 버려졌으면 사본(`kept`)이다.
    pub fn pick(
        &self,
        kept: Selection,
    ) -> Option<String> {
        let text = {
            let mut term = self.term.lock();
            term.selection.get_or_insert(kept);
            selection_text(&term).filter(|text| !text.is_empty())
        };
        *self.picked.lock().unwrap() = text.clone();
        text
    }

    /// 스크롤백과 화면의 글자 전체를 고르고, 그 글자를 고른 글자로 쥐어 돌려준다(끌기를 끝낸 것과 같다).
    /// 범위는 스크롤백 첫 줄부터 글자가 있는 마지막 줄까지다(그 아래 빈 줄은 줄바꿈만 늘린다). 글자가 하나도 없으면 고르지 않고 None이다.
    pub fn select_all(&self) -> Option<String> {
        let selection = {
            let term = self.term.lock();
            let first = -(term.history_size() as i32);
            let last = (first..term.screen_lines() as i32).rev().find(|line| !line_text(&term, Line(*line)).is_empty());
            last.map(|last| {
                let mut selection =
                    Selection::new(SelectionType::Simple, Point::new(Line(first), Column(0)), Side::Left);
                selection.update(Point::new(Line(last), Column(term.columns().saturating_sub(1))), Side::Right);
                selection
            })
        };
        selection.and_then(|selection| {
            self.select(selection.clone());
            self.pick(selection)
        })
    }

    /// 스크롤백과 화면을 비운다. 커서가 있는 줄(셸의 프롬프트)은 화면 맨 위로 올려 남긴다(기존 앱의 xterm.js `clear`와 같다).
    /// 셸에는 아무것도 보내지 않으므로 프로그램이 도는 중에도 입력이 끼어들지 않는다. 선택과 고른 글자는 풀린다.
    /// 대체 화면(vim·less 등)은 프로그램이 그리는 화면이라 건드리지 않는다 — 대체 화면에는 스크롤백도 없다.
    /// 저장된 커서(`ESC 7`)도 지운 줄 수만큼 위로 옮긴다(화면 위로 벗어나면 0행). 스크롤 영역(`ESC [ r`)은 그대로 둔다.
    ///
    /// 한계: 지우기는 앱이 쥔 격자에서만 일어나고 데몬에는 알리지 않는다. 데몬이 가진 화면은 그대로라,
    /// 이 터미널에 다시 붙으면(다른 창으로 옮기기·앱 재시작) 지운 내용이 재생으로 되살아난다.
    pub fn clear(&self) {
        {
            let mut term = self.term.lock();
            term.selection = None;
            term.scroll_display(Scroll::Bottom);
            if !term.mode().contains(TermMode::ALT_SCREEN) {
                let n_lines = term.screen_lines();
                let cursor_line = term.grid().cursor.point.line.0.max(0) as usize;
                let grid = term.grid_mut();
                // 커서 줄 위의 줄들을 밀어 올려 커서 줄을 맨 위에 둔다. 밀린 줄은 스크롤백으로 가고, 아래에서 스크롤백째 지운다.
                if cursor_line > 0 {
                    grid.scroll_up(&(Line(0)..Line(n_lines as i32)), cursor_line);
                    grid.cursor.point.line = Line(0);
                    let saved = grid.saved_cursor.point.line.0;
                    grid.saved_cursor.point.line = Line((saved - cursor_line as i32).max(0));
                }
                grid.reset_region(Line(1)..);
                grid.clear_history();
            }
        }
        *self.picked.lock().unwrap() = None;
        self.shared.dirty.store(true, Ordering::Relaxed);
    }

    /// 화면에 강조된 선택(끌어 고른 범위·찾기 일치)의 글자. 강조가 없으면 None이다.
    /// Windows·Linux의 Ctrl+C는 이것이 있을 때만 복사다 — 보이지 않는 글자 때문에 셸의 ^C가 막히면 안 된다.
    pub fn shown_text(&self) -> Option<String> {
        selection_text(&self.term.lock())
    }

    /// macOS Cmd+C가 복사할 글자. 화면에 강조된 선택이 있으면 그 글자이고,
    /// 화면 프로그램이 다시 그려 강조가 사라졌으면 마지막 끌기를 끝낸 순간에 고른 글자다. 둘 다 없으면 None이다.
    pub fn copy_text(&self) -> Option<String> {
        self.shown_text().or_else(|| self.picked.lock().unwrap().clone())
    }

    /// 마우스 보고(프로그램에 알리는 클릭·끌기·휠)를 데몬으로 보낸다. 글자 입력이 아니므로 선택과 고른 글자는 그대로 둔다.
    pub fn report_mouse(
        &self,
        bytes: Vec<u8>,
    ) {
        if let Some(input) = self.shared.input.lock().unwrap().as_ref() {
            input(bytes);
        }
    }

    /// 사용자 입력을 데몬으로 보낸다. 입력이 있으면 재생 뒤 안내(`replay_notice`)와 선택은 사라지고,
    /// 원격 기기가 바꾼 크기 상태였으면 이 창의 원래 칸 크기로 되돌린다.
    pub fn input(
        &self,
        bytes: Vec<u8>,
    ) {
        self.shared.replay_notice.store(false, Ordering::Relaxed);
        if self.shared.remote_resized.swap(false, Ordering::Relaxed) {
            let (cols, rows, cell_w, cell_h) = *self.shared.window_size.lock().unwrap();
            if cols > 0 && rows > 0 {
                self.resize(cols, rows, cell_w, cell_h);
            }
            self.shared.dirty.store(true, Ordering::Relaxed);
        }
        // 입력하면 선택은 풀린다(xterm.js와 같다). 그래야 선택이 남은 채로 명령을 실행해도 다음 Ctrl+C가 복사가 아닌 셸의 ^C가 된다.
        self.term.lock().selection = None;
        *self.picked.lock().unwrap() = None;
        if let Some(input) = self.shared.input.lock().unwrap().as_ref() {
            input(bytes);
        }
    }

    /// 다른 원격 기기가 바꾼 크기에 격자를 맞춘다(`RESIZE`를 되돌려 보내지 않는다).
    pub fn apply_remote_resize(
        &self,
        cols: u16,
        rows: u16,
    ) {
        if cols == 0 || rows == 0 {
            return;
        }
        {
            let mut term = self.term.lock();
            if term.columns() != cols as usize || term.screen_lines() != rows as usize {
                term.resize(GridSize { cols: cols as usize, rows: rows as usize });
            }
        }
        let mut size = self.shared.size.lock().unwrap();
        size.0 = cols;
        size.1 = rows;
        self.shared.remote_resized.store(true, Ordering::Relaxed);
        self.shared.dirty.store(true, Ordering::Relaxed);
    }

    /// 격자와 PTY를 같은 열·행으로 맞춘다. 같은 크기거나 재생 중이면 아무것도 하지 않고 false다.
    ///
    /// 원격 기기가 크기를 바꾼 상태(`remote_resized`)에서는 같은 창 크기의 반복 그리기 호출을 무시해 두 쪽이 크기를 두고 다투지 않는다.
    /// 창 자체가 새 크기로 바뀌거나 사용자가 이 창에 입력하면 원래대로 이 창 크기에 맞춘다.
    pub fn resize(
        &self,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) -> bool {
        let prev_window = {
            let mut win = self.shared.window_size.lock().unwrap();
            let prev = *win;
            *win = (cols, rows, cell_width, cell_height);
            prev
        };
        if self.shared.remote_resized.load(Ordering::Relaxed) {
            if prev_window.0 == cols && prev_window.1 == rows {
                return false;
            }
            self.shared.remote_resized.store(false, Ordering::Relaxed);
        }
        let replaying = self.shared.replaying.load(Ordering::Relaxed);
        let changed = !replaying && {
            let mut term = self.term.lock();
            let changed = term.columns() != cols as usize || term.screen_lines() != rows as usize;
            if changed {
                term.resize(GridSize { cols: cols as usize, rows: rows as usize });
            }
            changed
        };
        if changed {
            *self.shared.size.lock().unwrap() = (cols, rows, cell_width, cell_height);
            (self.resize_pty)(cols, rows);
        }
        changed
    }

    /// 쌓인 색 질의에 답한다. 프로그램이 그 번호의 색을 바꿔 두었으면 그 색을, 아니면 앱 기본 색을 셸에 쓴다.
    ///
    /// 격자에 바이트를 먹인 직후(격자 잠금을 놓은 뒤)에 부른다. 답할 질의가 없으면 아무 일도 하지 않는다.
    pub fn answer_color_requests(&self) {
        let requests = std::mem::take(&mut *self.shared.color_requests.lock().unwrap());
        for (index, format) in requests {
            let changed = self.term.lock().colors()[index];
            let text = format(changed.unwrap_or_else(|| default_palette_rgb(index)));
            if let Some(input) = self.shared.input.lock().unwrap().as_ref() {
                input(text.into_bytes());
            }
        }
    }

    /// 화면과 스크롤백을 비운다. 데몬이 화면 전체를 다시 보낼 때(`RESYNC`) 지금까지 쌓은 화면을 버리는 데 쓴다.
    pub fn reset_screen(&self) {
        // 터미널 초기화 시퀀스(RIS)는 화면·스크롤백·모드·선택을 처음 상태로 돌린다.
        let mut parser: Processor = Processor::new();
        parser.advance(&mut *self.term.lock(), b"\x1bc");
        self.shared.dirty.store(true, Ordering::Relaxed);
    }

    /// 보이는 화면을 줄 단위 글자로 돌려준다. 전각 글자의 둘째 칸은 건너뛰고 줄 끝 공백은 자른다.
    ///
    /// Examples
    /// --------
    /// | 화면 내용      | 결과(첫 줄)  |
    /// |----------------|--------------|
    /// | `한글 ab` + 공백 | `"한글 ab"`  |
    pub fn visible_text(&self) -> Vec<String> {
        let term = self.term.lock();
        (0..term.screen_lines()).map(|row| line_text(&term, Line(row as i32))).collect()
    }

    /// 지금 화면의 `row`번째 줄(위에서 0부터, 스크롤백을 올려 보는 중이면 그 화면 기준)의 글자와 글자마다의 시작 칸을 돌려준다.
    /// 전각 글자의 둘째 칸은 건너뛰므로 글자 수와 칸 수가 다를 수 있고, 줄 끝 공백은 자르지 않는다. 화면 밖 줄이면 둘 다 비어 있다.
    ///
    /// Examples
    /// --------
    /// | 줄 내용  | 글자      | 시작 칸    |
    /// |----------|-----------|------------|
    /// | `한a b`  | `한a b`   | 0, 2, 3, 4 |
    pub fn row_cells(
        &self,
        row: i32,
    ) -> (String, Vec<usize>) {
        let term = self.term.lock();
        let line = row - term.grid().display_offset() as i32;
        let mut text = String::new();
        let mut columns = Vec::new();
        if row >= 0 && (row as usize) < term.screen_lines() {
            let cells = &term.grid()[Line(line)];
            for col in 0..term.columns() {
                let cell = &cells[Column(col)];
                if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    text.push(cell.c);
                    columns.push(col);
                }
            }
        }
        (text, columns)
    }

    /// 화면 위로 밀려난 줄(스크롤백)의 글자. 오래된 줄이 먼저다.
    pub fn history_text(&self) -> Vec<String> {
        let term = self.term.lock();
        (1..=term.history_size()).rev().map(|back| line_text(&term, Line(-(back as i32)))).collect()
    }
}

/// 격자에 놓인 선택의 글자. 선택이 없으면 None이다.
/// 줄 단위 선택(세 번 누름)은 격자가 끝에 줄바꿈을 붙이지만 떼어 낸다 — 붙여 넣는 순간 셸이 그 줄을 실행하면 안 된다(xterm.js와 같다).
fn selection_text<T>(term: &Term<T>) -> Option<String> {
    let text = term.selection_to_string();
    match term.selection.as_ref().map(|selection| selection.ty) {
        Some(SelectionType::Lines) => text.map(|text| text.strip_suffix('\n').map(str::to_string).unwrap_or(text)),
        _ => text,
    }
}

/// 격자의 한 줄을 글자로 만든다. 넓은 글자의 빈 칸은 건너뛰고 줄 끝 공백은 뗀다.
fn line_text<T>(
    term: &Term<T>,
    line: Line,
) -> String {
    let grid = term.grid();
    let mut text = String::new();
    for col in 0..term.columns() {
        let cell = &grid[line][Column(col)];
        if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            text.push(cell.c);
            for extra in cell.zerowidth().into_iter().flatten() {
                text.push(*extra);
            }
        }
    }
    text.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use alacritty_terminal::index::{Point as GridPoint, Side};
    use alacritty_terminal::selection::{Selection, SelectionType};

    use super::*;

    #[test]
    fn test_user_input_clears_the_selection_but_a_copy_does_not_go_through_input() {
        let grid = Grid::new(10, 3, |_| {}, |_, _| {});
        let point = |column| GridPoint::new(Line(0), Column(column));
        let select = |grid: &Grid| {
            let mut selection = Selection::new(SelectionType::Simple, point(0), Side::Left);
            selection.update(point(2), Side::Right);
            grid.term.lock().selection = Some(selection);
        };
        select(&grid);
        assert!(grid.term.lock().selection.is_some());
        // 글자를 치거나 붙여넣거나 IME로 확정한 입력은 모두 `input`을 지나 선택을 푼다 — 그래야 다음 Ctrl+C가 셸의 ^C가 된다.
        grid.input(b"x".to_vec());
        assert!(grid.term.lock().selection.is_none());
    }

    #[test]
    fn test_text_picked_by_a_drag_survives_a_full_screen_program_redrawing_the_line() {
        let grid = Grid::new(20, 4, |_| {}, |_, _| {});
        feed(&grid, "hello world\r\nprompt> ");
        let mut selection = Selection::new(SelectionType::Simple, GridPoint::new(Line(0), Column(0)), Side::Left);
        selection.update(GridPoint::new(Line(0), Column(4)), Side::Right);
        assert_eq!(grid.pick(selection).as_deref(), Some("hello"));
        assert_eq!(grid.copy_text().as_deref(), Some("hello"));
        // Claude Code·Codex 같은 화면 프로그램은 같은 줄을 지우고(ESC[2K) 다시 쓴다. 격자는 지워진 줄과 겹치는 선택을 버린다.
        feed(&grid, "\x1b[1;1H\x1b[2Khello world");
        assert!(grid.term.lock().selection.is_none(), "alacritty drops a selection on an erased line");
        // 그래도 끌기를 끝낸 순간 고른 글자는 복사할 수 있어야 한다.
        assert_eq!(grid.copy_text().as_deref(), Some("hello"));
        // 강조는 사라졌으므로 Windows·Linux의 Ctrl+C가 보는 글자는 없다(셸의 ^C가 된다).
        assert_eq!(grid.shown_text(), None);
        // 마우스 보고는 글자 입력이 아니라 고른 글자를 지우지 않는다.
        grid.report_mouse(b"\x1b[<35;1;1M".to_vec());
        assert_eq!(grid.copy_text().as_deref(), Some("hello"));
        // 입력하면 고른 글자도 풀려 다음 Ctrl+C가 셸의 ^C가 된다.
        grid.input(b"x".to_vec());
        assert_eq!(grid.copy_text(), None);
    }

    #[test]
    fn test_a_drag_follows_its_text_when_output_pushes_the_screen_up() {
        let grid = Grid::new(20, 4, |_| {}, |_, _| {});
        feed(&grid, "a\r\nb\r\nc\r\n");
        // "b"(줄 1)에서 끌기 시작.
        let kept = Selection::new(SelectionType::Simple, GridPoint::new(Line(1), Column(0)), Side::Left);
        grid.select(kept.clone());
        // 끄는 중에 출력이 두 줄을 더해 화면이 한 줄 밀린다. "b"는 이제 줄 0이다.
        feed(&grid, "d\r\ne");
        // 보기의 사본을 그대로 늘리면 밀리기 전 좌표라 다른 글자가 잡힌다.
        let mut stale = kept.clone();
        stale.update(GridPoint::new(Line(0), Column(0)), Side::Right);
        let stale_text = {
            let mut term = grid.term.lock();
            let live = term.selection.replace(stale);
            let text = term.selection_to_string();
            term.selection = live;
            text
        };
        assert_ne!(stale_text.as_deref(), Some("b"));
        let kept = grid.drag_selection(kept, GridPoint::new(Line(0), Column(0)), Side::Right);
        assert_eq!(grid.pick(kept).as_deref(), Some("b"));
    }

    #[test]
    fn test_a_new_selection_forgets_the_text_picked_before() {
        let grid = Grid::new(20, 4, |_| {}, |_, _| {});
        feed(&grid, "hello");
        let at = |column| GridPoint::new(Line(0), Column(column));
        let mut selection = Selection::new(SelectionType::Simple, at(0), Side::Left);
        selection.update(at(4), Side::Right);
        grid.pick(selection);
        feed(&grid, "\x1b[2K");
        // 그냥 클릭은 빈 선택을 놓아 지난 글자를 버린다.
        grid.select(Selection::new(SelectionType::Simple, at(1), Side::Left));
        assert_eq!(grid.copy_text(), None);
    }

    #[test]
    fn test_program_clipboard_write_osc52_is_kept_for_the_clipboard_but_not_while_replaying() {
        let grid = Grid::new(20, 4, |_| {}, |_, _| {});
        // "hello"를 base64로 보낸 쓰기 요청.
        feed(&grid, "\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(grid.shared.clipboard.lock().unwrap().take().as_deref(), Some("hello"));
        // 읽기 요청('?')에는 아무것도 하지 않는다(답도 보내지 않는다).
        feed(&grid, "\x1b]52;c;?\x07");
        assert_eq!(grid.shared.clipboard.lock().unwrap().take(), None);
        grid.shared.replaying.store(true, Ordering::Relaxed);
        feed(&grid, "\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(grid.shared.clipboard.lock().unwrap().take(), None);
    }

    #[test]
    fn test_resize_updates_grid_and_asks_pty_once() {
        let resizes = Arc::new(Mutex::new(Vec::new()));
        let recorded = resizes.clone();
        let grid = Grid::new(80, 24, |_| {}, move |cols, rows| recorded.lock().unwrap().push((cols, rows)));
        assert!(grid.resize(100, 30, 8, 16));
        let (cols, rows) = {
            let term = grid.term.lock();
            (term.columns(), term.screen_lines())
        };
        assert_eq!((cols, rows), (100, 30));
        // 같은 크기를 다시 알려도 PTY에 다시 알리지 않는다.
        assert!(!grid.resize(100, 30, 8, 16));
        assert_eq!(*resizes.lock().unwrap(), vec![(100, 30)]);
    }

    #[test]
    fn test_history_text_holds_the_lines_pushed_above_the_screen_oldest_first() {
        let grid = Grid::new(10, 2, |_| {}, |_, _| {});
        let mut parser: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
        parser.advance(&mut *grid.term.lock(), b"one\r\ntwo\r\nthree\r\nfour");
        assert_eq!(grid.visible_text(), vec!["three".to_string(), "four".to_string()]);
        assert_eq!(grid.history_text(), vec!["one".to_string(), "two".to_string()]);
    }

    #[test]
    fn test_row_cells_gives_the_start_column_of_each_character_and_skips_wide_char_spacers() {
        let grid = Grid::new(10, 3, |_| {}, |_, _| {});
        let mut parser: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
        parser.advance(&mut *grid.term.lock(), "한a b".as_bytes());
        let (text, columns) = grid.row_cells(0);
        assert!(text.starts_with("한a b"));
        assert_eq!(&columns[..4], &[0, 2, 3, 4]);
        assert_eq!(grid.row_cells(7), (String::new(), Vec::new()));
        assert_eq!(grid.row_cells(-1), (String::new(), Vec::new()));
    }

    #[test]
    fn test_visible_text_skips_wide_char_spacers_and_trims_lines() {
        let grid = Grid::new(10, 3, |_| {}, |_, _| {});
        let mut parser: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
        parser.advance(&mut *grid.term.lock(), "한글 ab".as_bytes());
        assert_eq!(grid.visible_text(), vec!["한글 ab".to_string(), String::new(), String::new()]);
    }

    fn grid_recording_input() -> (Grid, Arc<Mutex<Vec<u8>>>) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let recorded = sent.clone();
        let grid = Grid::new(20, 5, move |bytes| recorded.lock().unwrap().extend(bytes), |_, _| {});
        (grid, sent)
    }

    fn feed(
        grid: &Grid,
        text: &str,
    ) {
        let mut parser: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
        parser.advance(&mut *grid.term.lock(), text.as_bytes());
    }

    #[test]
    fn test_resize_waits_while_replaying_and_applies_after() {
        let resizes = Arc::new(Mutex::new(Vec::new()));
        let recorded = resizes.clone();
        let grid = Grid::new(80, 24, |_| {}, move |cols, rows| recorded.lock().unwrap().push((cols, rows)));
        grid.shared.replaying.store(true, Ordering::Relaxed);
        // 재생 중에 줄이면 재생 바이트가 만든 화면이 다른 폭으로 접힌다. 재생이 끝날 때까지 크기를 바꾸지 않는다.
        assert!(!grid.resize(100, 30, 8, 16));
        assert_eq!(grid.term.lock().columns(), 80);
        assert!(resizes.lock().unwrap().is_empty());
        grid.shared.replaying.store(false, Ordering::Relaxed);
        assert!(grid.resize(100, 30, 8, 16));
        assert_eq!(*resizes.lock().unwrap(), vec![(100, 30)]);
    }

    /// 0xRRGGBB를 OSC 응답의 `rgb:RRRR/GGGG/BBBB` 꼴로.
    fn osc_rgb(value: u32) -> String {
        let (r, g, b) = ((value >> 16) & 0xff, (value >> 8) & 0xff, value & 0xff);
        format!("rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}")
    }

    #[test]
    fn test_color_query_answers_with_palette_colors_but_not_while_replaying() {
        let (grid, sent) = grid_recording_input();
        feed(&grid, "\x1b]11;?\x07");
        grid.answer_color_requests();
        let background = format!("\x1b]11;{}\x07", osc_rgb(default_bg()));
        assert_eq!(String::from_utf8(sent.lock().unwrap().clone()).unwrap(), background);
        sent.lock().unwrap().clear();
        feed(&grid, "\x1b]10;?\x1b\\");
        grid.answer_color_requests();
        let foreground = format!("\x1b]10;{}\x1b\\", osc_rgb(default_fg()));
        assert_eq!(String::from_utf8(sent.lock().unwrap().clone()).unwrap(), foreground);
        sent.lock().unwrap().clear();
        grid.shared.replaying.store(true, Ordering::Relaxed);
        feed(&grid, "\x1b]11;?\x07");
        grid.answer_color_requests();
        assert!(sent.lock().unwrap().is_empty(), "queries replayed from the past get no answer");
    }

    #[test]
    fn test_color_query_answers_with_the_color_the_program_set() {
        // 프로그램이 팔레트 1번과 배경색을 바꿔 두면, 이후 질의는 앱 기본 색이 아니라 그 색으로 답한다.
        let (grid, sent) = grid_recording_input();
        feed(&grid, "\x1b]4;1;rgb:12/34/56\x07\x1b]11;rgb:ab/cd/ef\x07");
        feed(&grid, "\x1b]4;1;?\x07\x1b]11;?\x07");
        grid.answer_color_requests();
        let answered = String::from_utf8(sent.lock().unwrap().clone()).unwrap();
        assert!(answered.contains("\x1b]4;1;rgb:1212/3434/5656\x07"), "{answered:?}");
        assert!(answered.contains("\x1b]11;rgb:abab/cdcd/efef\x07"), "{answered:?}");
    }

    #[test]
    fn test_word_and_line_selections_pick_the_whole_word_and_the_whole_wrapped_line() {
        let grid = Grid::new(10, 4, |_| {}, |_, _| {});
        // 10칸에 넘치는 첫 줄은 자동 줄바꿈으로 둘째 줄에 이어진다.
        feed(&grid, "ls src/a.js(x)\r\nnext");
        let at = |line, column| GridPoint::new(Line(line), Column(column));
        // 두 번 누름: 누른 자리의 단어. 경로의 `/`·`.`은 단어에 들고 괄호·공백에서 끊긴다.
        // 보기처럼 누를 때 격자에 선택을 놓고(`select`) 뗄 때 고른다(`pick`).
        let pick = |selection: Selection| {
            grid.select(selection.clone());
            grid.pick(selection)
        };
        let word = Selection::new(SelectionType::Semantic, at(0, 5), Side::Left);
        assert_eq!(pick(word).as_deref(), Some("src/a.js"));
        // 세 번 누름: 자동 줄바꿈으로 이어진 줄 전체.
        let line = Selection::new(SelectionType::Lines, at(1, 1), Side::Left);
        // 끝의 줄바꿈은 떼어 붙여 넣어도 바로 실행되지 않는다.
        assert_eq!(pick(line).as_deref(), Some("ls src/a.js(x)"));
        // 단어 선택을 끌면 끝도 단어 단위로 늘어난다.
        let mut dragged = Selection::new(SelectionType::Semantic, at(0, 0), Side::Left);
        dragged.update(at(0, 4), Side::Left);
        assert_eq!(pick(dragged).as_deref(), Some("ls src/a.js"));
    }

    #[test]
    fn test_select_all_picks_the_scrollback_and_the_screen() {
        let grid = Grid::new(10, 2, |_| {}, |_, _| {});
        feed(&grid, "one\r\ntwo\r\nthree");
        assert_eq!(grid.select_all().as_deref(), Some("one\ntwo\nthree"));
        // 고른 글자로 쥐므로 다시 그리기로 강조가 사라져도 macOS의 Cmd+C가 복사한다.
        grid.term.lock().selection = None;
        assert_eq!(grid.copy_text().as_deref(), Some("one\ntwo\nthree"));
        let empty = Grid::new(10, 2, |_| {}, |_, _| {});
        assert_eq!(empty.select_all(), None);
    }

    #[test]
    fn test_clear_keeps_the_cursor_line_at_the_top_and_forgets_the_rest_without_sending_input() {
        let (grid, sent) = grid_recording_input();
        feed(&grid, "a\r\nb\r\nc\r\nd\r\ne\r\nf\r\n$ ls");
        grid.select_all();
        grid.term.lock().scroll_display(Scroll::Delta(2));
        grid.clear();
        assert_eq!(grid.visible_text(), ["$ ls", "", "", "", ""]);
        assert_eq!(grid.term.lock().history_size(), 0);
        assert_eq!(grid.term.lock().grid().cursor.point, GridPoint::new(Line(0), Column(4)));
        assert_eq!(grid.term.lock().grid().display_offset(), 0);
        assert_eq!(grid.copy_text(), None, "the selection and the picked text are gone");
        assert!(sent.lock().unwrap().is_empty(), "nothing is typed into the shell");
        // 셸이 이어 쓰는 글자는 남긴 프롬프트 줄 뒤에 붙는다.
        feed(&grid, "\r\nout");
        assert_eq!(grid.visible_text()[..2], ["$ ls".to_string(), "out".to_string()]);
    }

    #[test]
    fn test_clear_moves_the_saved_cursor_up_by_the_cleared_lines() {
        let grid = Grid::new(10, 5, |_| {}, |_, _| {});
        // 3행에 커서를 저장(ESC 7)하고 4행에서 지운다: 저장된 커서는 4줄 올라가 화면 밖이므로 0행이 된다.
        feed(&grid, "a\r\nb\r\nc\r\nd\x1b7\r\n$ ");
        grid.clear();
        assert_eq!(grid.term.lock().grid().saved_cursor.point.line, Line(0));
        let grid = Grid::new(10, 5, |_| {}, |_, _| {});
        feed(&grid, "\x1b[5;1Hx\x1b7\x1b[2;1H$ ");
        grid.clear();
        // 저장된 커서(4행)는 지운 1줄만큼 올라가 3행이 된다.
        assert_eq!(grid.term.lock().grid().saved_cursor.point.line, Line(3));
    }

    #[test]
    fn test_clear_leaves_the_alternate_screen_to_the_program() {
        let grid = Grid::new(10, 3, |_| {}, |_, _| {});
        feed(&grid, "\x1b[?1049hvim\r\nbody");
        grid.clear();
        assert_eq!(grid.visible_text(), ["vim", "body", ""]);
    }

    #[test]
    fn test_clear_screen_state_forgets_screen_and_scrollback() {
        let grid = Grid::new(10, 3, |_| {}, |_, _| {});
        feed(&grid, "a\r\nb\r\nc\r\nd\r\ne");
        assert!(grid.term.lock().history_size() > 0);
        grid.reset_screen();
        assert_eq!(grid.visible_text(), vec![String::new(), String::new(), String::new()]);
        assert_eq!(grid.term.lock().history_size(), 0);
    }
}
