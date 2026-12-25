//! 앱 창의 뿌리 보기: Work 목록, 탭 줄, 선택한 터미널, 묻기 창, 연결 안내를 한 창에 모은다.
//!
//! 창은 데몬 연결을 기다리지 않고 먼저 뜬다. 연결·되살리기는 다른 스레드에서 하고, 끝나면 터미널 탭이 채워진다.
//! 터미널마다 보기(`TerminalView`) 하나를 만들되 선택한 탭의 보기만 그린다. 숨은 탭의 출력은 계속 격자에 쌓인다.
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    AnyWindowHandle, AppContext, Context, DragMoveEvent, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Render,
    ScrollHandle, StatefulInteractiveElement, Styled, Window, div, px,
};
use paddock_core::agent_account::Runtime;
use paddock_core::app_shortcut::{AppShortcut, app_shortcut, file_shortcut, preview_shortcut};
use paddock_core::entry_name::{EntryNameCheck, validate_entry_name};
use paddock_core::file_tree::{files_folder, initial_selection};
use paddock_core::key_encoding::{KeyInput, ShortcutScheme};
use paddock_core::layout_model::{Orientation, drag_boundary};
use paddock_core::markdown_view::ViewChoices;
use paddock_core::menu_nav::NavKey;
use paddock_core::pane_columns::{split_body_width, strip_body_size};
use paddock_core::paste_paths::place_of;
use paddock_core::paths::file_name_of;
use paddock_core::theme::{dialog as dialog_size, sidebar, split, status_bar, tab, text};
use paddock_core::unsaved::{UnsavedSet, needs_close_prompt};
use paddock_core::usage_scopes::{BarMode, bar_groups, bar_mode, observed_scope, search_visible};
use paddock_core::wheel_zoom::{WheelZoom, ZoomStep};
use paddock_core::work_model::{Candidate, GroupKey, NewPlace, TabTarget, folder_name, tab_target};
use paddock_protocol::frame::Frame;
use paddock_protocol::message::{Kill, PROTOCOL_VERSION, kind};
use serde_json::Value;

use crate::accounts::window::AccountsPanel;
use crate::app_log;
use crate::chrome::{ButtonKind, button, ui_family, zpx};
use crate::daemon_client::{Policy, request_shutdown, restart_stalled_daemon};
use crate::daemon_launch::sibling_daemon_exe;
use crate::done_notice::DoneNotice;
use crate::done_sound;
use crate::files::active::{SelectionChange, file_stays_active};
use crate::files::images::Graveyard;
use crate::files::menu_model::reveal_command;
use crate::files::open::FileStamp;
use crate::files::pane::{FileContent, file_divider, file_pane};
use crate::files::state::FilesState;
use crate::git::state::{GitState, Repo};
use crate::look::colors;
pub use crate::overlay::Overlay;
use crate::waiting_flow::{WaitingFlow, key_input};
use crate::wheel_zoom::{WheelZoomTarget, wheel_zoom_catcher, zoom_shortcuts};
use crate::windows::DetachedHandle;

/// 상태 줄 묶음 캐시의 열쇠: book 변경 번호, 분 단위 현재 시각, 켜진 도구(Claude·Codex·Antigravity).
type BarKey = (u64, i64, bool, bool, bool);
use crate::panes::pane_area;
use crate::quick_settings::model::{QuickState, Row};
use crate::quick_settings::panel::quick_panel;
use crate::quit_policy::{
    OnQuit, QuitStep, may_save_state_on_close, quit_and_stop_all_step, quit_step, read_on_quit, write_on_quit,
};
use crate::scm::ScmState;
use crate::search::SearchState;
use crate::settings::{Settings, key};
use crate::shell_choice::{Environment, available_environments, default_shell, folder_want};
use crate::sidebar_resize::SidebarDrag;
use crate::startup::{
    OpenedTerminal, Startup, new_terminal_want, open_new_terminal, open_workspace, restore_terminals,
};
use crate::state_store;
use crate::tab_drag::{DragFileTab, DragTab};
use crate::tabs::{StripGeometry, overflow_look, scroll_by_step, tab_bar};
use crate::terminal::ime::SentComposition;
use crate::terminal::paint::{GlyphCache, hsla};
use crate::terminal::session::{TerminalSession, Want};
use crate::terminal::view::{OpenLink, TerminalView};
use crate::titlebar::titlebar_view;
use crate::usage::data::{StatusItems, UsageData};
use crate::work::list_view::work_list;
use crate::work::menu::menu_panel;
use crate::work::menu_model::{
    ContextMenu, MenuAction, MenuKind, folder_note, menu_rect, panel_height_for, panel_width, switch_hint,
};
use crate::work::repo_read::RepoReader;
use crate::work::terminal_row::RowTarget;
use crate::workspace::{TabRef, Workspace};

gpui_kit::actions!(paddock_window, [StepPreviousTab, StepNextTab, SearchInFolderFromEditor, StartAnotherAi]);

/// 텍스트 보기 편집기가 쥔 `Ctrl+←/→`(단어 이동)를 앱의 탭 이동으로 되돌리는 키 연결을 등록한다. 앱 시작 때 한 번 부른다.
///
/// 키 연결은 키 누름 처리기보다 먼저 실행되므로, 편집기에 포커스가 있으면 `capture_key_down`의 앱 단축키가 이 두 키를 받지 못한다.
/// 읽기 전용 보기에서는 글자 단위 이동이 필요 없고 탭 이동은 터미널과 같은 키여야 하므로 편집기 문맥에서만 앱 동작으로 덮는다.
///
/// macOS는 탭 이동(Cmd+Shift+[ / ])을 편집기 부품이 쓰지 않아 덮을 키 연결이 없고 Ctrl+←/→는 앱이 가로채지 않는다.
/// 대신 편집기 부품이 쥔 Cmd+Shift+F(찾아 바꾸기)를 앱의 폴더 검색으로 덮고, 찾아 바꾸기는 Cmd+Option+F로 옮긴다(VS Code 맥 관례).
///
/// 두 체계 모두 터미널 안의 Tab·Shift+Tab은 창 뿌리 부품의 포커스 이동 키 연결을 끈다. 그래야 키가 터미널 키 처리기에 닿아 셸의 탭 완성(`\t`·`ESC [ Z`)으로 간다.
pub fn bind_keys(cx: &mut gpui_kit::App) {
    cx.bind_keys([
        gpui_kit::KeyBinding::new("tab", gpui_kit::NoAction, Some("Terminal")),
        gpui_kit::KeyBinding::new("shift-tab", gpui_kit::NoAction, Some("Terminal")),
        // Use another AI 창의 글 칸에서 Ctrl+Enter(macOS는 Cmd+Enter)는 줄바꿈 대신 보내기다. 그냥 Enter는 글 칸의 줄바꿈이다.
        gpui_kit::KeyBinding::new("secondary-enter", StartAnotherAi, Some("AnotherAiDialog > Input")),
    ]);
    match ShortcutScheme::NATIVE {
        ShortcutScheme::Ctrl => cx.bind_keys([
            gpui_kit::KeyBinding::new("ctrl-left", StepPreviousTab, Some("Input && mode == editor")),
            gpui_kit::KeyBinding::new("ctrl-right", StepNextTab, Some("Input && mode == editor")),
        ]),
        ShortcutScheme::Command => cx.bind_keys([
            gpui_kit::KeyBinding::new("cmd-shift-f", SearchInFolderFromEditor, Some("Input && mode == editor")),
            gpui_kit::KeyBinding::new(
                "cmd-alt-f",
                gpui_kit::component::input::Replace,
                Some("Input && mode == editor"),
            ),
        ]),
    }
}

/// 터미널 상태(에이전트 활동·완료 알림)가 바뀌었는지 확인하는 간격. 바뀐 것이 있을 때만 목록을 다시 그린다.
const AGENT_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// 키보드로 탭을 옮긴 뒤 선택한 탭을 보이게 하는 스크롤을 다시 적용하는 시간.
const REVEAL_SETTLE: Duration = Duration::from_millis(400);

/// 복사 안내(`Copied N characters`)를 상태 줄에 보이는 시간.
const COPY_NOTICE_DURATION: Duration = Duration::from_secs(2);

/// 종료 때 `KILL` 요청이 데몬 쪽으로 쓰이기를 기다리는 최대 시간.
const KILL_FLUSH_WAIT: Duration = Duration::from_secs(2);

/// 탭 하나가 쥔 것: 데몬 세션과 그 터미널의 보기.
pub struct TabContent {
    pub session: TerminalSession,
    pub view: Entity<TerminalView>,
}

/// 터미널 없이 사용자에게 상황을 알리고 다음 행동을 고르게 하는 안내.
pub enum Notice {
    /// 실행 중인 터미널 데몬의 프로토콜 버전이 이 앱과 다르다. 교체하거나 앱을 끝낸다.
    /// `daemon_version`이 None이면 인사를 거절한 옛 데몬(버전 1)이라 교체가 프로세스를 강제로 끝낸다.
    ProtocolMismatch { daemon_version: Option<u32> },
    /// 실행 중인 터미널 데몬이 응답하지 않는다. 다시 시작하거나 앱을 끝낸다.
    DaemonStalled,
    /// 데몬에 연결하지 못했다. 서버나 시스템이 준 문장을 그대로 보인다.
    Failed(String),
}

/// 프로토콜 불일치 안내의 제목과 설명.
///
/// 인사를 거절한 옛 데몬(`daemon_version`이 None)은 종료 요청을 받지 못해 강제로 끝내야 하므로, 마지막 몇 초의 터미널 기록이
/// 사라질 수 있음을 설명에 더한다.
fn protocol_mismatch_text(daemon_version: Option<u32>) -> (String, String) {
    let headline = format!(
        "The running terminal daemon speaks protocol v{}; this Paddock needs v{PROTOCOL_VERSION}",
        daemon_version.unwrap_or(1)
    );
    let mut detail = "Replacing it ends the terminals it holds".to_string();
    if daemon_version.is_none() {
        detail.push_str(" (forced stop — the last few seconds of terminal history may be lost)");
    }
    detail.push_str(". Quit leaves it running untouched.");
    (headline, detail)
}

/// 창이 지금 보여 주는 단계.
pub(crate) enum Phase {
    /// 데몬에 연결해 터미널을 얻는 중이다. 문장은 무엇을 하는 중인지 알린다.
    Connecting(&'static str),
    Ready,
    Notice(Notice),
}

/// 이름 바꾸기 창이 바꿀 대상.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameTarget {
    Terminal(u32),
    /// 작업 폴더의 목록 표시 이름(디스크의 폴더 이름은 그대로).
    Folder(String),
    /// 파일 목록의 파일·폴더 이름(디스크의 이름이 바뀐다).
    Entry {
        path: String,
        is_dir: bool,
    },
}

/// 터미널 선택이 바뀔 수 있는 연산 앞의 활성 상태.
pub(crate) struct ActiveSnapshot {
    was_file_active: bool,
    /// 그때 보이던 묶음의 터미널.
    group_ids: Vec<u32>,
}

/// 키를 받는 탭이 터미널인지 파일 탭인지. `Workspace::selected`는 "마지막으로 고른 터미널"이라 파일 탭이 활성이어도 그대로다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Active {
    Terminal,
    /// 이 묶음 파일 칸의 선택한 탭이 활성이다. 보는 묶음이 다른 곳으로 바뀌면(이름표가 다르면) 터미널이 활성인 것으로 본다.
    File(GroupKey),
}

/// 칸 경계 끌기를 시작할 때 알리는 값.
pub struct DividerStart {
    /// 끄는 경계가 속한 분할의 자리(자식 번호의 열).
    pub path: Vec<usize>,
    /// 경계 앞쪽 칸의 번호(`index`와 `index + 1`번째 칸 사이의 경계).
    pub index: usize,
    pub orientation: Orientation,
    /// 누른 자리의 화면 좌표(가로 분할은 x, 세로 분할은 y).
    pub position: f32,
    /// 터미널 배치와 파일 칸 사이의 경계다(이때 `path`·`index`는 쓰지 않는다).
    pub file: bool,
}

/// 끌고 있는 칸 경계. 끌기를 시작할 때의 크기 비율을 기준으로 끈 거리만큼 옮긴다.
struct DividerDrag {
    start: DividerStart,
    sizes: Vec<f64>,
    /// 끌기 시작 때 그 분할이 끌 방향으로 차지한 길이(화면 크기 단위).
    extent: f32,
}

/// 데몬에 연결하는 방식.
#[derive(Clone, Copy)]
enum Connect {
    /// 데몬에 연결한다. 데몬이 앱과 다르면 `policy`를 따른다.
    Open(Policy),
    /// 멈춘 데몬을 끝내고 새로 띄워 연결한다.
    RestartStalled,
}

/// 앱 창의 뿌리 보기.
pub struct WorkWindow {
    daemon_exe: Option<PathBuf>,
    pub(crate) phase: Phase,
    pub(crate) workspace: Workspace<TabContent>,
    pub(crate) cache: Rc<RefCell<GlyphCache>>,
    /// 키·포커스 이동으로 이미 내보낸 조합 글자의 기억. 이 창의 모든 터미널 보기가 함께 쥔다.
    pub(crate) already_sent: SentComposition,
    /// 터미널이 없을 때 키를 받는 자리.
    pub(crate) focus: FocusHandle,
    /// 묻기 창이 떠 있는 동안 키를 받는 자리. 터미널이 글자를 받지 못하게 포커스를 옮겨 둔다.
    pub(crate) overlay_focus: FocusHandle,
    pub(crate) overlay: Overlay,
    /// 열려 있는 우클릭·환경 고르기 메뉴.
    pub(crate) menu: Option<ContextMenu>,
    /// 이름 바꾸기 창의 입력칸.
    pub(crate) rename_input: Option<Entity<InputState>>,
    /// 사이드바 파일 목록의 상태(보이는 폴더·펼친 폴더·읽기 결과).
    pub(crate) files: FilesState,
    /// 디스크에 쓰는 모든 일(붙여넣기 복사·그림 저장·이름 바꾸기, 이어서 파일 저장·바꾸기)이 지나는 한 길.
    pub(crate) writes: crate::files::write_service::WriteService,
    /// 보이는 폴더의 Git 상태(변경 목록·표시 조회표·실행 시점 판정).
    pub(crate) git: GitState,
    /// Source control 보기 상태(사이드바 보기·커밋 입력칸·접은 구획).
    pub(crate) scm: ScmState,
    /// 폴더 검색 보기 상태(열림·질의 입력칸·결과).
    pub(crate) search: SearchState,
    /// 파일을 연 뒤 가야 할 줄(경로별, 1부터). 편집기가 처음 그려지면 그 줄로 스크롤하고 지운다.
    pub(crate) pending_lines: HashMap<String, usize>,
    /// 새 파일·새 폴더 창의 입력칸.
    pub(crate) entry_input: Option<Entity<InputState>>,
    /// 탭 줄에 초점이 있다(빈 자리를 눌렀을 때). ←·→·Home·End가 탭을 고르고, Enter·Esc·다른 누름·다른 키가 거둔다.
    pub(crate) tab_bar_focused: bool,
    /// 터미널 안 찾기 띠(`Ctrl+Shift+H`). 열려 있지 않으면 None.
    pub(crate) find: Option<crate::terminal::find_bar::FindBar>,
    /// 터미널 행을 끌어 오는 중 놓을 자리 표식: (대상 터미널 행, 행 앞/뒤).
    pub(crate) row_drop: Option<(u32, paddock_core::work_model::DropPosition)>,
    /// 키를 받는 탭: 터미널 또는 파일 탭.
    active: Active,
    /// 묶음마다 마지막으로 활성이었던 쪽이 파일 탭이었는지. 보이는 묶음이 저절로 바뀔 때(닫기) 그 묶음의 마지막 상태로 돌아가는 데 쓴다.
    file_active_memory: HashMap<GroupKey, bool>,
    /// `Open as text anyway`로 연 파일. 다시 읽을 때도 이진 판정을 건너뛴다(저장하지 않아 재실행하면 사라진다).
    pub(crate) forced_text: HashSet<String>,
    /// 열린 파일 탭의 내용(경로별). 같은 파일이 여러 묶음에 열려 있어도 한 벌을 나눠 쓴다.
    pub(crate) file_views: HashMap<String, FileContent>,
    /// 열린 파일이 마지막으로 읽힐 때의 쓴 시각·크기. 달라지면 다시 읽는다.
    pub(crate) file_stamps: HashMap<String, Option<FileStamp>>,
    /// 열린 파일의 변경 확인을 마지막으로 시작한 시각과 확인이 도는 중인지.
    pub(crate) open_files_checked_at: Option<Instant>,
    pub(crate) open_files_checking: bool,
    /// 지금 도는 열린 파일 변경 확인을 시작한 시각과 그 확인의 번호. 오래 돌아오지 않으면 새 확인을 허용하고 옛 결과는 버린다.
    pub(crate) open_files_check_started: Option<Instant>,
    pub(crate) open_files_check_generation: u64,
    /// 고치고 아직 저장하지 않은 파일(편집기의 글자 변경이 넣고, 저장하거나 디스크에서 다시 읽으면 뺀다).
    pub(crate) unsaved: UnsavedSet,
    /// 저장하지 않은 편집이 있는데 디스크의 파일이 바뀐 파일. 띠가 `Reload`·`Keep mine`을 묻는다.
    pub(crate) disk_changed: HashSet<String>,
    /// 저장 명령이 가 있는 파일(결과가 오기 전에 다시 저장하지 않는다).
    pub(crate) saving: HashSet<String>,
    /// `saving` 중 자동 저장이 보낸 파일. 이 저장이 디스크 변경과 부딪혀도 덮어쓰기 묻기 창을 띄우지 않는다.
    pub(crate) auto_saving: HashSet<String>,
    /// 편집 설정(자동 저장·줄 바꿈)의 현재 값. 설정을 바꿀 때만 다시 읽는다.
    pub(crate) editor_settings: crate::files::editing::EditorSettings,
    /// 방금 저장한 파일과 그 시각. 상태 줄이 2초 동안 `Saved`를 보인다.
    pub(crate) saved_flash: Option<(String, Instant)>,
    /// 종료 묻기에서 `Save all`을 골라 저장 결과를 기다리는 파일. 모두 저장되면 창을 닫는다.
    pub(crate) quit_saving: HashSet<String>,
    /// 사건이 이어지는 동안 미루는 일의 기다림(자동 저장은 파일마다, 창 위치 저장은 하나).
    pub(crate) quiet: paddock_core::debounce::Debounce,
    /// 줄로 가기 창(Ctrl+G)의 입력칸.
    pub(crate) goto_input: Option<Entity<InputState>>,
    /// 모은 검토 메모(창 수명, 파일로 남기지 않는다)와 메모 입력창의 입력칸.
    pub(crate) notes: Vec<paddock_core::review_notes::Note>,
    pub(crate) note_input: Option<Entity<InputState>>,
    /// 열려 있는 파일 빠른 열기(닫으면 색인과 함께 버린다).
    pub(crate) quick_open: Option<crate::quick_open::QuickOpenState>,
    /// Ctrl+휠 화면 배율의 휠 이벤트 누적.
    wheel_zoom: WheelZoom,
    /// Use another AI 창. 창이 열려 있는 동안만 있다.
    pub(crate) another_ai: Option<crate::another_ai::dialog::UseAnotherAiState>,
    /// 바꾸기를 보낸 뒤 결과를 기다리는 동안, 저장하지 않아 건너뛴 파일의 이름(결과 문장에 덧붙인다).
    pub(crate) replace_skipped: Vec<String>,
    /// 이름 바꾸기 명령을 보내고 결과를 기다리는 항목의 옛 경로(그 안의 파일은 이 동안 저장하지 않는다 — 옛 경로에 파일이 다시 생기지 않게).
    pub(crate) renaming: Vec<String>,
    /// `Don't Save`로 탭을 닫았는데 저장 명령이 이미 가 있던 파일(결과가 오면 저장됐음을 상태 줄에 알린다).
    pub(crate) closed_while_saving: HashSet<String>,
    /// `Save`를 골라 닫으려는 파일 탭의 경로(저장이 끝나면 닫는다).
    pub(crate) close_after_save: HashMap<String, GroupKey>,
    /// 덮어쓰기 묻기를 기다리는 파일(묻기 창이 하나 떠 있는 동안 도착한 충돌). 앞에서부터 차례로 묻는다.
    pub(crate) overwrite_queue: std::collections::VecDeque<String>,
    /// 파일마다 자기 쓰기가 끝났을 때의 변경 확인 세대. 그 세대 이하 확인의 결과는 자기 쓰기를 본 것일 수 있어 그 파일에 한해 버린다.
    pub(crate) own_write_generation: HashMap<String, u64>,
    /// 저장하지 않은 파일에 대한 종료 묻기를 마쳤다(저장했거나 버리기로 했다). 창 닫기가 다시 묻지 않는다.
    pub(crate) quit_unsaved_resolved: bool,
    /// 열린 파일을 마지막으로 확인했을 때 본 파일 감시의 사건 횟수(`FilesState::n_events`). 달라지면 감시하는 폴더 안 열린 파일을 바로 확인한다.
    pub(crate) open_files_events_seen: usize,
    /// 파일마다 마지막으로 고른 Markdown 보기 방식.
    pub(crate) markdown_views: ViewChoices,
    /// 닫힌 이미지·PDF 쪽의 그래픽 메모리 반납 대기소. 다음 그리기에서 비운다.
    pub(crate) graveyard: Graveyard,
    /// 파일 칸이 있을 때 터미널 배치와 파일 칸을 합친 본문 폭(화면 크기 단위). 경계를 끌 때 비율의 기준이다.
    file_body_width: Cell<f32>,
    /// Accounts 창의 상태.
    pub(crate) accounts: AccountsPanel,
    /// 폰 원격(Tailscale) 창의 상태.
    pub(crate) remote: crate::remote::RemotePanel,
    /// 빠른 설정 패널의 열림·펼친 선택상자.
    pub(crate) quick: QuickState,
    /// 패널을 열 때 읽은, 이 컴퓨터에 설치된 글꼴 이름들.
    pub(crate) installed_fonts: Vec<String>,
    /// 패널을 열 때(그리고 값을 바꿀 때) 읽은 설정. 패널을 그릴 때마다 설정 파일을 다시 읽지 않으려고 둔다.
    pub(crate) quick_settings: Settings,
    /// 상태 줄 사용량: 도구별 선택과 읽기 결과. 읽기는 작업 스레드가 하고 창은 결과만 받는다.
    pub(crate) usage: UsageData,
    /// 상태 줄 Memory 게이지와 90% 경고.
    pub(crate) memory: crate::usage::memory::MemoryState,
    /// Paddock 전용 Claude 설정(설정 파일·스크립트 사본·실행 래퍼·WSL `.bashrc` 줄)을 쓰는 작업 줄.
    setup: crate::usage::setup::Setup,
    /// 같은 문장을 반복해 띄우지 않으려고 마지막으로 알린 설정 쓰기 결과 문장을 기억한다.
    setup_notices: crate::usage::setup::NoticeFilter,
    /// 마지막 `~/.bashrc` 줄 작업의 결과 상태(`added`·`present`·`removed`·`absent`·`blocked`). 한 적이 없으면 None.
    pub(crate) wsl_launcher_state: Option<String>,
    /// WSL 실행 래퍼 묻기 창을 띄울 차례를 기다린다(다른 묻기 창이 열려 있을 수 있어서다).
    wsl_launcher_question_pending: bool,
    /// 열려 있는 사용량 목록(팝업).
    pub(crate) usage_popup: Option<crate::usage::popup::PopupState>,
    /// 계정을 바꾸는 중인 터미널(같은 터미널의 두 번째 요청을 막는다).
    pub(crate) switching: HashSet<u32>,
    /// 마지막으로 그린 상태 줄 사용량 모양(펼침·접힘). 자동 점검이 읽는다.
    pub(crate) usage_mode: Cell<BarMode>,
    /// 상태 줄 묶음 계산 결과와 그 열쇠(book 변경 번호·분 단위 현재 시각·켜진 도구). 열쇠가 같으면 매 그리기마다 다시 계산하지 않는다.
    bar_cache: RefCell<Option<(BarKey, Rc<Vec<paddock_core::usage_scopes::GroupView>>)>>,
    /// 마지막으로 `pump_usage`가 반영한 관찰 대상(터미널·그 상태 번호·파일 탭 여부). 같으면 200 ms마다 상태를 복제·잠그지 않는다.
    usage_observed: RefCell<Option<(Option<u32>, bool, Vec<(u32, u32)>)>>,
    /// `Show N more`를 눌러 한도 없이 보이는 작업 폴더.
    pub(crate) show_all: HashSet<String>,
    /// 작업 폴더의 `.git`을 읽어 저장소 묶음의 입력(`Folder::repo`)을 채우는 도구.
    repo_reader: RepoReader,
    /// 종료 묻기의 "Don't ask again" 선택.
    pub(crate) remember_choice: bool,
    /// 데몬이 앱의 작업 개체에서 분리되지 못해 앱을 닫으면 터미널도 끝난다.
    pub(crate) breakaway_denied: bool,
    /// 쓰는 데몬의 실행 파일이 이 앱의 것과 다르다(프로토콜은 같아 계속 쓴다). 데몬 쪽 수정은 터미널을 모두 닫고 다시 시작해야 반영된다.
    /// 시작할 때 한 번만 정한다. 쓰는 중에 앱 옆 데몬 파일이 바뀌어도(개발 중 재빌드) 이 값은 그대로다 — 세션 중에는
    /// 데몬을 바꾸지 않으므로, 다음 시작 때 다시 판정하면 된다.
    pub(crate) daemon_outdated: bool,
    /// 사용자가 종료를 정했다. 창 닫기 요청이 다시 묻지 않고 닫는다.
    quit_confirmed: bool,
    /// 사용자가 Stop all로 모든 터미널을 끝내기로 했다. 이후 어떤 저장도 이 표시를 지우지 않도록 창이 쥐고, 저장할 때마다 state.json에 함께 적는다.
    stopped_by_user: bool,
    /// 마지막으로 실패한 동작을 알리는 문장.
    pub(crate) status: Option<String>,
    /// 터미널에서 글자를 복사했다는 안내와 그 안내의 세대 번호. `status`(오류·경고)와 따로 두어 서로 덮어쓰지 않는다.
    /// 새 복사가 오면 세대 번호가 올라, 앞 복사의 타이머가 새 안내를 지우지 못한다.
    copy_notice: Option<(u64, String)>,
    /// 마지막으로 낸 복사 안내의 세대 번호.
    copy_notice_generation: u64,
    /// 에이전트 완료 알림의 미확인 표시와 소리 쿨다운.
    pub(crate) done: DoneNotice,
    /// 기다리는 터미널 기록, 들렀다 돌아오는 진행 상태, 그 단축키.
    pub(crate) waiting_flow: WaitingFlow,
    /// 탭마다 마지막으로 반영한 상태 번호. 번호가 달라진 탭이 있을 때만 다시 그린다.
    seen_state_versions: BTreeMap<u32, u32>,
    /// 다른 터미널에서 온 글: 터미널 번호마다 붙일 때를 기다리며 들고 있는 글(메모리에만 둔다).
    pub(crate) held: crate::another_ai::held::HeldTexts,
    /// 글을 입력 줄에 놓았다고 상태 줄에 알린 기억. 그 터미널이 실행을 시작하거나 닫히면 상태 줄의 안내를 지운다.
    pub(crate) placed_notice: Option<crate::another_ai::held::PlacedNotice>,
    /// 의견을 물은 대상 터미널마다 답을 돌려받을 연결.
    pub(crate) links: crate::another_ai::link::Links,
    /// 비차단 선제 감시(Watchdog) 상태 모음.
    pub(crate) watchdogs: crate::another_ai::watchdogs::Watchdogs,
    /// 로컬 MCP 서버와 공유하는 열린 탭·감시 상태·비동기 질문 큐.
    pub(crate) mcp_snapshot: std::sync::Arc<std::sync::Mutex<crate::another_ai::mcp_server::McpSnapshot>>,
    /// 로컬 Streamable-HTTP MCP 서버(작업자 AI의 `ask_partner_async` 수신).
    #[allow(dead_code)]
    pub(crate) mcp_server: Option<crate::another_ai::mcp_server::PartnerMcpServer>,
    /// 완료 알림의 시각 기준(밀리초).
    pub(crate) started: Instant,
    /// 탭 묶음(칸 열)마다의 가로 스크롤 상태. 번호는 묶음 번호이고, 칸 위 탭 줄은 1000 이상이다.
    pub(crate) tab_scrolls: RefCell<BTreeMap<usize, ScrollHandle>>,
    /// 다음 그리기에서 선택한 탭을 보이는 곳으로 스크롤한다. 키보드로 탭을 옮긴 직후에만 켠다.
    pub(crate) reveal_selected: Cell<bool>,
    /// 키보드로 탭을 옮긴 뒤 이 시각까지의 그리기에서도 선택한 탭을 보이게 다시 스크롤한다. 넘김 단추가 새로 생기며 탭 상자가
    /// 좁아진 뒤의 그리기에서 위치를 바로잡는 데 쓴다.
    reveal_until: Cell<Option<Instant>>,
    /// 마지막으로 그린 탭 줄 넘침 모양. 스크롤 상자가 배치된 뒤 모양이 달라지면 다시 그린다.
    last_overflow: RefCell<Vec<(usize, bool, bool)>>,
    /// 그리는 동안 잰 본문 크기(화면 크기 단위). 아직 못 쟀으면 (0, 0).
    pub(crate) body_size: Rc<Cell<(f32, f32)>>,
    /// 탭 줄이 마지막으로 쓴 본문 크기. 잰 크기와 달라지면 다시 그린다.
    body_size_used: Cell<(f32, f32)>,
    /// 그리는 동안 잰 탭 줄 오른쪽 단추 묶음(계정·가지·칸 나누기 등)의 폭(화면 크기 단위). 아직 못 쟀으면 None.
    pub(crate) right_buttons_width: Rc<Cell<Option<f32>>>,
    /// 탭 줄이 마지막으로 쓴 오른쪽 단추 묶음 폭. 잰 폭과 달라지면 다시 그린다.
    right_buttons_width_used: Cell<Option<f32>>,
    /// 마지막으로 그렸을 때의 창 크기. `body_size`는 그 그리기에서 잰 값이라, 창 크기가 달라졌으면 낡았다.
    rendered_viewport: Cell<(f32, f32)>,
    /// 끌고 있는 칸 경계.
    divider_drag: Option<DividerDrag>,
    /// 사이드바 폭(논리 px). 사용자가 경계선을 끌어 바꾸며 `window.json`에 저장한다.
    pub(crate) sidebar_width: f32,
    /// 끌고 있는 사이드바 경계선.
    pub(crate) sidebar_drag: Option<SidebarDrag>,
    /// Work 목록 구획이 펼쳐져 있다. 머리줄의 접기 표지가 바꾸고 `state.json`에 저장한다.
    pub(crate) work_expanded: bool,
    /// 끌고 있는 탭(본 창에서 끌기 시작한 것). 창 밖에서 뗀 MouseUp이 이 상태로 새 창 열기를 정한다.
    pub(crate) tab_drag: Option<crate::tab_drag_model::TabDrag>,
    /// 끌어 온 탭이 놓일 자리 미리보기(이 창에서 끌거나 분리 창에서 끌어 왔다).
    pub(crate) dock_preview: Option<crate::tab_drag_model::DockPreview>,
    /// 칸 배치가 그려진 본문의 왼쪽 위(창 안 좌표). 놓을 자리를 찾는 칸 상자의 원점이다.
    pub(crate) body_origin: Rc<Cell<(f32, f32)>>,
    /// 이 창(본 창)의 손잡이. 분리 창이 본 창의 메서드를 부를 때 이 손잡이로 부른다 — 분리 창의 `window`로 묻기·메뉴·포커스를 열면 본 창이 그리지 못한다.
    pub(crate) main_window: AnyWindowHandle,
    /// 열려 있는 분리 창(터미널 번호별). 분리 창은 탭 하나를 보이고, 탭·세션·Work 목록의 소속은 본 창이 쥔다.
    pub(crate) detached_windows: BTreeMap<u32, DetachedHandle>,
    /// 열려 있는 파일 분리 창(파일 탭 열쇠별). 파일 내용·저장하지 않은 표시·편집기는 본 창이 쥐고 분리 창은 빌려 그린다.
    pub(crate) detached_file_windows: BTreeMap<String, DetachedHandle>,
    /// 분리 창의 파일 단축키(줄로 가기·검토 메모)가 묻기 창을 연 동안 그 파일 탭의 열쇠. 이 동안 "지금 파일 탭"은 이 파일이다.
    pub(crate) detached_file_context: Option<String>,
    /// 끌고 있는 파일 탭(본 창에서 끌기 시작한 것). 파일 탭은 칸에 놓을 수 없고 창 밖에서 뗄 때만 새 창으로 뗀다.
    pub(crate) file_drag: Option<crate::tab_drag_model::FileDrag>,
    /// 본 창을 앞으로 가져오라고 요청한 횟수. 자동 점검이 화면 밖 창을 실제로 활성화하지 않고 요청만 세는 데 쓴다.
    pub(crate) n_main_activation_requests: u32,
    #[cfg(feature = "automation")]
    pub(crate) hooks: Option<crate::automation::Hooks>,
    /// 자동 점검: 마지막 갱신 루프 시각과 그 사이 가장 길었던 간격. 타이머가 늦게 깨운 시간도 들어가므로 창 스레드가 막힌 시간이 아니라 그 상한이다.
    #[cfg(feature = "automation")]
    pub(crate) tick_gap: (Option<Instant>, Duration),
    /// 자동 점검: 직전 갱신 루프 때 창 스레드의 CPU 사용 누계, 가장 긴 간격 동안 쓴 CPU 시간, 어느 간격에서든 쓴 CPU 시간의 최댓값.
    /// 간격이 길어도 CPU를 쓰지 않았으면 창 스레드는 막힌 것이 아니라 잠들어 있었다.
    #[cfg(feature = "automation")]
    pub(crate) tick_cpu: (Duration, Duration, Duration),
    /// 자동 점검: 상태 글 재료(`Probe`)를 마지막으로 조립한 시각. 조립은 화면 전체의 요약을 만들어 비싸므로 `PROBE_INTERVAL`마다만 한다.
    #[cfg(feature = "automation")]
    pub(crate) probe_at: Option<Instant>,
    /// 자동 점검: 선택한 터미널 화면에서 실제 파일을 가리키는 경로 링크(터미널 번호와 함께). 갱신 루프가 터미널 보기의 확인 기억에서 채운다.
    #[cfg(feature = "automation")]
    pub(crate) term_links: Vec<(u32, crate::terminal_link::Target)>,
}

impl WorkWindow {
    /// 창을 만들고 데몬 연결을 다른 스레드에서 시작한다. 창 닫기 요청은 종료 묻기를 거치게 한다.
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let daemon_exe = sibling_daemon_exe();
        let phase = match &daemon_exe {
            Ok(_) => Phase::Connecting("Connecting to the terminal daemon..."),
            Err(error) => Phase::Notice(Notice::Failed(error.to_string())),
        };
        let mut this = Self {
            daemon_exe: daemon_exe.ok(),
            phase,
            workspace: Workspace::default(),
            cache: Rc::new(RefCell::new(GlyphCache::default())),
            already_sent: SentComposition::default(),
            focus: cx.focus_handle(),
            overlay_focus: cx.focus_handle(),
            overlay: Overlay::None,
            menu: None,
            rename_input: None,
            files: FilesState::default(),
            writes: crate::files::write_service::WriteService::new(),
            git: GitState::default(),
            scm: ScmState::default(),
            search: SearchState::default(),
            pending_lines: HashMap::new(),
            entry_input: None,
            tab_bar_focused: false,
            find: None,
            row_drop: None,
            active: Active::Terminal,
            file_active_memory: HashMap::new(),
            forced_text: HashSet::new(),
            file_views: HashMap::new(),
            file_stamps: HashMap::new(),
            open_files_checked_at: None,
            open_files_checking: false,
            open_files_check_started: None,
            open_files_check_generation: 0,
            unsaved: UnsavedSet::default(),
            disk_changed: HashSet::new(),
            saving: HashSet::new(),
            auto_saving: HashSet::new(),
            editor_settings: crate::files::editing::EditorSettings::load(),
            saved_flash: None,
            quit_saving: HashSet::new(),
            quiet: Default::default(),
            goto_input: None,
            notes: Vec::new(),
            note_input: None,
            quick_open: None,
            wheel_zoom: WheelZoom::default(),
            another_ai: None,
            replace_skipped: Vec::new(),
            renaming: Vec::new(),
            closed_while_saving: HashSet::new(),
            close_after_save: HashMap::new(),
            overwrite_queue: std::collections::VecDeque::new(),
            own_write_generation: HashMap::new(),
            quit_unsaved_resolved: false,
            open_files_events_seen: 0,
            markdown_views: ViewChoices::default(),
            graveyard: Graveyard::default(),
            file_body_width: Cell::new(0.0),
            accounts: AccountsPanel::default(),
            remote: {
                let settings = Settings::load();
                crate::remote::RemotePanel::new(
                    settings.values().remote_enabled(),
                    settings.values().remote_https_port(),
                )
            },
            quick: QuickState::default(),
            installed_fonts: Vec::new(),
            quick_settings: Settings::default(),
            usage: {
                let settings = Settings::load();
                UsageData::new(
                    &state_store::load_saved().usage_selection,
                    StatusItems::from_settings(settings.values()),
                )
            },
            usage_popup: None,
            memory: Default::default(),
            setup: crate::usage::setup::Setup::new(),
            setup_notices: Default::default(),
            wsl_launcher_state: None,
            wsl_launcher_question_pending: false,
            usage_mode: Cell::new(BarMode::Full),
            switching: HashSet::new(),
            bar_cache: RefCell::new(None),
            usage_observed: RefCell::new(None),
            show_all: HashSet::new(),
            repo_reader: RepoReader::new(),
            remember_choice: false,
            breakaway_denied: false,
            daemon_outdated: false,
            quit_confirmed: false,
            stopped_by_user: false,
            status: None,
            copy_notice: None,
            copy_notice_generation: 0,
            done: DoneNotice::default(),
            waiting_flow: WaitingFlow::new(Settings::load().values().next_waiting_shortcut()),
            seen_state_versions: BTreeMap::new(),
            held: crate::another_ai::held::HeldTexts::default(),
            placed_notice: None,
            links: crate::another_ai::link::Links::default(),
            watchdogs: crate::another_ai::watchdogs::Watchdogs::load_default(),
            mcp_snapshot: {
                // 아래에서 같은 Arc를 서버와 공유하도록 임시 생성 후 재사용한다.
                std::sync::Arc::new(std::sync::Mutex::new(crate::another_ai::mcp_server::McpSnapshot::default()))
            },
            mcp_server: None,
            started: Instant::now(),
            tab_scrolls: RefCell::new(BTreeMap::new()),
            reveal_selected: Cell::new(false),
            reveal_until: Cell::new(None),
            last_overflow: RefCell::new(Vec::new()),
            body_size: Rc::new(Cell::new((0.0, 0.0))),
            body_size_used: Cell::new((0.0, 0.0)),
            right_buttons_width: Rc::new(Cell::new(None)),
            right_buttons_width_used: Cell::new(None),
            rendered_viewport: Cell::new((0.0, 0.0)),
            divider_drag: None,
            // 자동 점검의 화면 밖 창은 사용자가 저장한 폭을 쓰지 않는다(점검 결과가 사용자의 설정에 흔들리지 않게).
            sidebar_width: if crate::windows::is_offscreen() {
                sidebar::DEFAULT_WIDTH
            } else {
                state_store::load_window().and_then(|saved| saved.sidebar_width).unwrap_or(sidebar::DEFAULT_WIDTH)
            },
            sidebar_drag: None,
            work_expanded: true,
            tab_drag: None,
            dock_preview: None,
            body_origin: Rc::new(Cell::new((0.0, 0.0))),
            main_window: window.window_handle(),
            detached_windows: BTreeMap::new(),
            detached_file_windows: BTreeMap::new(),
            detached_file_context: None,
            file_drag: None,
            n_main_activation_requests: 0,
            #[cfg(feature = "automation")]
            hooks: None,
            #[cfg(feature = "automation")]
            tick_gap: (None, Duration::ZERO),
            #[cfg(feature = "automation")]
            tick_cpu: (Duration::ZERO, Duration::ZERO, Duration::ZERO),
            #[cfg(feature = "automation")]
            probe_at: None,
            #[cfg(feature = "automation")]
            term_links: Vec::new(),
        };
        window.focus(&this.focus, cx);
        let entity = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            entity.update(cx, |this, cx| this.on_close_requested(window, cx)).unwrap_or(true)
        });
        if this.daemon_exe.is_some() {
            this.connect(Connect::Open(Policy::ReplaceIfIdle), window, cx);
        }
        this.watch_agents(window, cx);
        this.remote_watch_loop(window, cx);
        // 창 크기가 바뀌는 사건에서 바로 다시 그린다. 200ms 주기 확인을 기다리면 탭 열 구간이 그만큼 낡은 폭으로 남는다.
        // 창 위치·크기도 다음 시작에 되살리려고 움직임이 멈추면 저장한다.
        cx.observe_window_bounds(window, |this, window, cx| {
            this.save_window_placement_soon(window, cx);
            cx.notify();
        })
        .detach();
        // 창이 비활성이 되면 끝나지 않은 탭 끌기를 버린다(창 밖에서 뗀 MouseUp을 받지 못한 경우의 잔존 방지).
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.reset_tab_drag(window, cx);
            }
        })
        .detach();
        // Esc는 편집기가 키 연결로 먼저 받아 여러 커서를 하나로 줄이고 키 처리기에는 닿지 않는다. 그래서 키가 처리된 뒤 알려 주는 관찰자에서
        // "다음 같은 글자" 기록을 비운다(분리 창의 편집기 키도 여기로 온다).
        cx.observe_keystrokes(|this, event, _window, _cx| {
            if event.keystroke.key == "escape" {
                this.forget_occurrence_trails();
            }
        })
        .detach();
        this.start_setup();
        this
    }

    /// 앱을 시작할 때 한 번, 지난번 설정(`usage/state.json`)대로 Paddock 전용 Claude 설정 파일과 `claude` 실행 래퍼를 다시 만든다.
    /// 앱을 새 판으로 올리거나 설정 폴더를 옮겨도 경로가 맞게 되고, 실패해도 앱은 그대로 시작한다(실패 문장은 상태 줄에 보인다).
    fn start_setup(&self) {
        let settings = Settings::load();
        let values = settings.values();
        self.setup.submit(crate::usage::setup::Job::Start {
            claude: values.status_item(key::STATUS_BAR_CLAUDE),
            memory: (values.memory_notice(), values.memory_notice_minimum_mb()),
            status_hook: values.agent_status_hook(),
            launcher: values.wsl_claude_launcher(),
        });
    }

    /// Paddock 전용 Claude 설정 쓰기의 요청을 넘기고 끝난 결과를 반영한다. 화면을 다시 그려야 하면 true다.
    ///
    /// 결과 문장은 상태 줄에 한 번 보인다(같은 문장이 이어지면 다시 띄우지 않고, 성공하면 기억을 비운다).
    fn pump_setup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut changed = false;
        while let Some(done) = self.setup.try_next() {
            for notice in &done.notices {
                app_log::event(&format!("setup: {notice}"));
            }
            if let Some(notice) = self.setup_notices.fresh(&done.notices) {
                self.status = Some(notice);
            }
            if done.usage_changed {
                self.usage.reread();
            }
            if done.launcher.is_some() {
                self.wsl_launcher_state = done.launcher;
            }
            self.wsl_launcher_question_pending |= done.ask_launcher;
            changed = true;
        }
        if self.wsl_launcher_question_pending && self.overlay == Overlay::None {
            self.wsl_launcher_question_pending = false;
            // 터미널에서 한글을 조합하던 중이면 먼저 확정하고, 묻기 창이 키 초점을 가져가 조합 글자가 뒤의 터미널로 들어가지 않게 한다.
            self.settle_composition(window, cx);
            self.open_overlay(Overlay::WslLauncher, window, cx);
            changed = true;
        }
        changed
    }

    /// WSL 묻기 창의 답. 설정에 남기고(`on`·`off`) 창을 닫는다. 설정이 바뀌면 `.bashrc` 줄을 넣거나 뺀다.
    pub(crate) fn wsl_launcher_answer(
        &mut self,
        turn_on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_overlay(window, cx);
        self.apply_setting(key::WSL_CLAUDE_LAUNCHER, Value::from(if turn_on { "on" } else { "off" }), cx);
    }

    /// 설정을 바꾼 뒤 그 설정이 Paddock 전용 Claude 설정 파일에 닿는 것이면 쓰기 작업을 요청한다.
    pub(crate) fn setup_after_setting(
        &mut self,
        setting_key: &str,
    ) {
        use crate::usage::setup::Job;
        use paddock_core::settings_text::WslClaudeLauncherSetting;
        let values = self.quick_settings.values();
        match setting_key {
            // 상태 줄의 Claude usage 항목이 사용량 표시 설정의 기준이다: 켜면 상태 줄을 넣고 끄면 뺀다.
            key::STATUS_BAR_CLAUDE => {
                self.setup.submit(Job::Claude { enabled: values.status_item(key::STATUS_BAR_CLAUDE), announce: false })
            }
            key::MEMORY_NOTICE | key::MEMORY_NOTICE_MINIMUM_MB => self.setup.submit(Job::MemoryNotice {
                enabled: values.memory_notice(),
                minimum_mb: values.memory_notice_minimum_mb(),
            }),
            key::AGENT_STATUS_HOOK => self.setup.submit(Job::StatusHook { enabled: values.agent_status_hook() }),
            key::WSL_CLAUDE_LAUNCHER => match values.wsl_claude_launcher() {
                WslClaudeLauncherSetting::On => self.setup.submit(Job::WslLauncher { enable: true, quiet: false }),
                WslClaudeLauncherSetting::Off => self.setup.submit(Job::WslLauncher { enable: false, quiet: false }),
                // `ask`로 되돌려도 이미 넣은 줄은 그대로 둔다.
                WslClaudeLauncherSetting::Ask => {}
            },
            _ => {}
        }
    }

    /// 터미널 상태가 바뀌었는지 주기적으로 확인하는 일을 시작한다. 창이 사라지면 끝난다.
    fn watch_agents(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(AGENT_POLL_INTERVAL).await;
                if this.update_in(cx, |this, window, cx| this.refresh_agents(window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// 데몬이 알려 온 상태 변화를 반영한다: 바뀐 탭이 있으면 다시 그리고, 완료 알림은 미확인 표시와 소리로 바꾼다.
    ///
    /// 지금 보는 터미널(선택됨·창 활성)은 확인한 것으로 보아 소리도 표시도 없다.
    fn refresh_agents(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 지금 사람이 보고 있는 터미널: 활성인 본 창의 선택한 터미널(다른 창에 있는 터미널은 본 창에서 보이지 않는다)과 활성인 분리 창의 터미널.
        let mut watching: Vec<u32> = window
            .is_window_active()
            .then(|| self.workspace.selected())
            .flatten()
            .filter(|id| !self.workspace.is_detached(*id))
            .into_iter()
            .collect();
        watching.extend(
            self.detached_windows.iter().filter(|(_, detached)| detached.shared.active.get()).map(|(id, _)| *id),
        );
        let now = self.started.elapsed().as_millis() as u64;
        let mut changed = false;
        let mut finished_ids = Vec::new();
        for tab in self.workspace.tabs() {
            let shared = &tab.content.session.grid.shared;
            let version = shared.state_version.load(Ordering::Relaxed);
            if self.seen_state_versions.insert(tab.id, version) != Some(version) {
                changed = true;
            }
            for _ in 0..shared.finished_pending.swap(0, Ordering::Relaxed) {
                finished_ids.push(tab.id);
            }
        }
        if !finished_ids.is_empty() {
            let sound_enabled = Settings::load().agent_done_sound();
            for &id in &finished_ids {
                if self.done.on_finished(id, watching.contains(&id), sound_enabled, now).sound {
                    done_sound::request(id);
                }
            }
            changed = true;
        }
        for id in &watching {
            if self.done.acknowledge(*id) {
                changed = true;
            }
        }
        if self.poll_waiting(&finished_ids, window, cx) {
            changed = true;
        }
        if self.pump_held(&watching, cx) {
            changed = true;
        }
        if self.pump_placed_notice() {
            changed = true;
        }
        self.pump_links(cx);
        self.pump_watchdogs(cx);
        self.pump_another_ai(cx);
        if self.layout_measures_changed() {
            changed = true;
        }
        let listings_before = self.files.n_listings();
        if self.sync_files(window) {
            changed = true;
        }
        if self.sync_search(window, cx) {
            changed = true;
        }
        if self.pump_writes(window, cx) {
            changed = true;
        }
        self.apply_pending_lines(window, cx);
        self.watch_open_files(self.files.n_listings() != listings_before, window, cx);
        if self.load_visible_file(window, cx) {
            changed = true;
        }
        if self.pump_git(window, cx) {
            changed = true;
        }
        if self.pump_usage(window) {
            #[cfg(feature = "automation")]
            crate::automation::count_changed(crate::automation::Cause::Usage);
            changed = true;
        }
        if self.pump_memory(window) {
            #[cfg(feature = "automation")]
            crate::automation::count_changed(crate::automation::Cause::Memory);
            changed = true;
        }
        if self.pump_setup(window, cx) {
            #[cfg(feature = "automation")]
            crate::automation::count_changed(crate::automation::Cause::Setup);
            changed = true;
        }
        if self.pump_repos() {
            changed = true;
        }
        if changed && self.promote_agents() {
            self.persist();
        }
        if changed {
            cx.notify();
        }
    }

    /// 작업 폴더의 `.git` 읽기 결과를 폴더의 저장소 key로 기록하고, 아직 읽지 못한 폴더의 읽기를 시작한다.
    /// 같은 저장소의 폴더가 한 묶음으로 보이게 하는 입력이다. 기록이 바뀌어 다시 그려야 하면 true다.
    fn pump_repos(&mut self) -> bool {
        let mut changed = false;
        for (folder, repo) in self.repo_reader.finished(self.workspace.work()) {
            if self.workspace.work().folder_repo(&folder) != repo.as_deref() {
                self.workspace.work_mut().set_folder_repo(&folder, repo.as_deref());
                changed = true;
            }
        }
        self.repo_reader.request(self.workspace.work());
        if changed {
            self.persist();
        }
        changed
    }

    /// 상태 줄 사용량을 갱신한다: 보고 있는 터미널의 범위로 선택을 바꾸고, 끝난 읽기를 반영하고, 주기가 되면 새로 읽는다.
    /// 선택이 바뀌어 저장할 값이 생겼으면 state.json에 쓴다. 화면을 다시 그려야 하면 true다.
    fn pump_usage(
        &mut self,
        window: &Window,
    ) -> bool {
        // 보는 터미널과 열려 있는 터미널들의 상태 번호가 지난 틱과 같으면 상태를 복제·잠그지 않고 읽기 진행만 이어 간다.
        let is_file = self.file_active();
        let selected = (!is_file).then(|| self.workspace.selected().and_then(|id| self.workspace.tab(id))).flatten();
        let versions: Vec<(u32, u32)> = self
            .workspace
            .tabs()
            .iter()
            .map(|tab| (tab.id, tab.content.session.grid.shared.state_version.load(Ordering::Relaxed)))
            .collect();
        let key = (selected.map(|tab| tab.id), is_file, versions);
        let mut redraw = false;
        if self.usage_observed.borrow().as_ref() != Some(&key) {
            *self.usage_observed.borrow_mut() = Some(key);
            let observed = selected.map(|tab| {
                (
                    tab.id,
                    tab.content.session.grid.shared.state.lock().ok().and_then(|state| state.clone()),
                    (tab.content.session.shell == "wsl").then(|| tab.content.session.wsl_distribution.clone()),
                )
            });
            let (terminal, state, wsl) = match observed {
                Some((id, state, wsl)) => (Some(id), state, wsl),
                None => (None, None, None),
            };
            let account = state.as_ref().and_then(|state| state.account.clone());
            let program = state.as_ref().and_then(|state| state.program.clone());
            let environment = match &wsl {
                Some(distribution) => (Runtime::Wsl, distribution.as_deref()),
                None => (Runtime::Native, None),
            };
            let open_scopes: Vec<paddock_core::agent_account::Scope> = self
                .workspace
                .tabs()
                .iter()
                .filter_map(|tab| {
                    let state = tab.content.session.grid.shared.state.lock().ok().and_then(|state| state.clone())?;
                    observed_scope(state.account.as_ref(), state.program.as_deref())
                })
                .collect();
            redraw = self.usage.observe(terminal, account.as_ref(), program.as_deref(), environment);
            redraw |= self.usage.observe_sessions(open_scopes);
        }
        redraw |= self.usage.tick(window.is_window_active(), self.usage_popup.is_some());
        if let Some(popup) = self.usage_popup.as_mut()
            && popup.retrying
            && !self.usage.is_reading()
        {
            popup.retrying = false;
            redraw = true;
        }
        if self.usage.unsaved_selection.take().is_some() {
            self.persist();
        }
        redraw
    }

    /// Memory 게이지를 갱신한다: 항목이 켜져 있고 창이 포커스를 가진 동안(자동 점검은 늘) 10초마다 데몬에 WSL 메모리를 묻고(Windows),
    /// 이 컴퓨터 몫은 직접 읽는다. 새 답이 오거나 물을 때가 되면 게이지와 경고를 다시 계산한다. 화면을 다시 그려야 하면 true다.
    fn pump_memory(
        &mut self,
        window: &Window,
    ) -> bool {
        let mut changed = false;
        if self.usage.items.memory {
            let now = Instant::now();
            let may_ask = window.is_window_active() || cfg!(feature = "automation");
            let mut recompute = self.memory.take_new_report();
            if may_ask && self.memory.due(now) {
                self.memory.mark_requested(now);
                if cfg!(windows)
                    && let Some(tab) = self.workspace.tabs().first()
                {
                    let _ = tab.content.session.outbox.send(&Frame::new(kind::MEMORY_REQUEST, Vec::new()));
                }
                recompute = true;
            }
            if recompute {
                let workspace = &self.workspace;
                changed = self.memory.refresh(&|id| workspace.tab(id).map(|tab| workspace.name(tab.id).to_string()));
            }
        } else {
            changed = self.memory.clear();
        }
        changed
    }

    /// 경고의 `Go to <이름>`: 그 터미널을 선택하고 경고를 닫는다.
    pub(crate) fn memory_go_to(
        &mut self,
        id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.memory.dismiss();
        if self.workspace.tab(id).is_some() {
            self.select_tab(id, window, cx);
        }
        cx.notify();
    }

    /// 상태 줄 사용량 항목의 켬/끔.
    pub(crate) fn usage_items(&self) -> StatusItems {
        self.usage.items
    }

    /// 본문 크기·탭 줄 오른쪽 단추 묶음 폭·탭 줄 넘침 모양이 마지막으로 그린 것과 달라졌는지. 모두 그린 뒤에야 알 수 있어, 달라졌으면 한 번 더 그린다.
    ///
    /// 스크롤 위치는 건드리지 않는다 — 사용자가 옮긴 탭 줄이 주기 갱신 때 되돌아가지 않는다.
    fn layout_measures_changed(&self) -> bool {
        let overflow: Vec<(usize, bool, bool)> = self
            .tab_scrolls
            .borrow()
            .iter()
            .map(|(key, handle)| {
                let look = overflow_look(handle);
                (*key, look.hidden_left, look.hidden_right)
            })
            .collect();
        let overflow_changed = *self.last_overflow.borrow() != overflow;
        *self.last_overflow.borrow_mut() = overflow;
        overflow_changed
            || self.body_size.get() != self.body_size_used.get()
            || self.right_buttons_width.get() != self.right_buttons_width_used.get()
    }

    /// 키보드로 탭을 옮긴 직후라 이번 그리기에서 선택한 탭을 보이게 스크롤해야 하는지.
    pub(crate) fn reveal_pending(&self) -> bool {
        self.reveal_selected.get() || self.reveal_until.get().is_some_and(|until| Instant::now() < until)
    }

    /// `key`번 탭 묶음의 스크롤 상태. 없으면 만든다.
    pub(crate) fn tab_scroll(
        &self,
        key: usize,
    ) -> ScrollHandle {
        self.tab_scrolls.borrow_mut().entry(key).or_default().clone()
    }

    /// 넘김 단추: 탭 묶음을 한 걸음 옮긴다.
    pub(crate) fn scroll_tabs(
        &self,
        handle: &ScrollHandle,
        toward_right: bool,
    ) {
        self.cancel_reveal();
        scroll_by_step(handle, toward_right);
    }

    /// 사용자가 넘김 단추나 휠로 탭 줄을 직접 움직이면 키보드 이동 뒤의 재스크롤을 바로 멈춘다.
    pub(crate) fn cancel_reveal(&self) {
        self.reveal_selected.set(false);
        self.reveal_until.set(None);
    }

    /// 에이전트가 실행 중인 터미널을 그 터미널의 현재 폴더의 작업 폴더로 올린다. 목록이 바뀌었으면 true다.
    ///
    /// 폴더를 아직 모르는 터미널은 올리지 않고 다음 상태 변화 때 다시 본다. 에이전트가 끝나도 터미널은 폴더에 남는다.
    fn promote_agents(&mut self) -> bool {
        let candidates: Vec<Candidate> = self
            .workspace
            .tabs()
            .iter()
            .filter_map(|tab| {
                let state = tab.content.session.grid.shared.state.lock().unwrap().clone()?;
                Some(Candidate {
                    id: tab.id,
                    cwd: state.cwd,
                    program: state.program,
                    is_agent: state.is_agent,
                    name: self.workspace.name(tab.id).to_string(),
                })
            })
            .collect();
        let before = self.snapshot_active();
        let promotion = self.workspace.promote(&candidates);
        // 묶음이 폴더로 올라가며 이름표가 바뀌어도 파일 탭이 활성인 채로 이어진다.
        self.settle_active(before, false);
        if !promotion.promoted.is_empty() {
            app_log::event(&format!(
                "work list: {} terminals moved to folders, {} folders added",
                promotion.promoted.len(),
                promotion.added.len()
            ));
        }
        !promotion.promoted.is_empty()
    }

    pub fn n_terminals(&self) -> usize {
        self.workspace.tabs().len()
    }

    /// 데몬 연결과 터미널 되살리기를 다른 스레드에서 하고, 끝나면 결과를 창에 반영한다.
    fn connect(
        &mut self,
        how: Connect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(daemon_exe) = self.daemon_exe.clone() {
            self.phase = Phase::Connecting(match how {
                Connect::Open(Policy::Keep | Policy::ReplaceIfIdle) => "Connecting to the terminal daemon...",
                Connect::Open(Policy::Replace) => "Replacing the terminal daemon...",
                Connect::RestartStalled => "Restarting the terminal daemon...",
            });
            cx.notify();
            cx.spawn_in(window, async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let started = Instant::now();
                        match how {
                            Connect::Open(policy) => open_workspace(&daemon_exe, policy, started),
                            Connect::RestartStalled => restart_stalled_daemon(&daemon_exe)
                                .and_then(|connection| restore_terminals(&daemon_exe, connection, started))
                                .map(Startup::Ready),
                        }
                    })
                    .await;
                let _ = this.update_in(cx, |this, window, cx| this.finish_connect(result, window, cx));
            })
            .detach();
        }
    }

    fn finish_connect(
        &mut self,
        result: io::Result<Startup>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(Startup::Ready(restored)) => {
                self.breakaway_denied = restored.breakaway_denied;
                self.daemon_outdated = restored.daemon_outdated;
                self.workspace.set_work(restored.work);
                for OpenedTerminal { session } in restored.terminals {
                    self.attach_tab(session, window, cx);
                }
                self.workspace.set_layouts(restored.layouts);
                self.workspace.set_sidebar_collapsed(restored.sidebar_collapsed);
                self.workspace.select_or_first(restored.selected);
                self.workspace.set_files(restored.files);
                self.files.files_expanded = !restored.files_collapsed;
                self.work_expanded = !restored.work_collapsed;
                self.phase = Phase::Ready;
                self.load_visible_file(window, cx);
                self.focus_selected(window, cx);
                self.persist();
                self.remote_startup(window, cx);
                app_log::event(&format!(
                    "window ready with {} terminals{}",
                    self.n_terminals(),
                    if self.daemon_outdated { " (using the previous terminal daemon)" } else { "" }
                ));
            }
            Ok(Startup::ProtocolMismatch { daemon_version }) => {
                self.phase = Phase::Notice(Notice::ProtocolMismatch { daemon_version })
            }
            Ok(Startup::DaemonStalled) => self.phase = Phase::Notice(Notice::DaemonStalled),
            Err(error) => self.phase = Phase::Notice(Notice::Failed(error.to_string())),
        }
        cx.notify();
    }

    /// 세션에 터미널 보기를 만든다.
    pub(crate) fn view_of(
        &self,
        session: &TerminalSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalView> {
        let grid = session.grid.clone();
        let cache = self.cache.clone();
        let already_sent = self.already_sent.clone();
        let paste_place = place_of(&session.shell, std::env::consts::OS);
        let view = cx.new(|cx| TerminalView::new(grid, cache, already_sent, paste_place, window, cx));
        // 터미널 글자 위의 파일 경로를 Ctrl+클릭하면 그 파일을 파일 탭으로 연다(줄 번호가 있으면 그 줄로 간다).
        cx.subscribe_in(&view, window, |this, _view, event: &OpenLink, window, cx| {
            this.open_terminal_link(&event.target, window, cx)
        })
        .detach();
        // 경로 없는 클립보드 그림: 쓰기 길로 `pasted-images`에 저장하고, 끝나면 그 경로를 이 터미널에 붙여 넣는다.
        let terminal = session.id;
        cx.subscribe_in(&view, window, move |this, _view, event: &crate::terminal::view::PasteImage, _window, _cx| {
            this.writes.submit(crate::files::write_service::WriteCommand::pasted_image(
                crate::files::write_service::PastedImageOwner::Terminal(terminal),
                event.kind,
                event.bytes.clone(),
            ));
        })
        .detach();
        cx.subscribe_in(&view, window, |this, _view, _event: &crate::terminal::view::PasteRefused, _window, cx| {
            this.status = Some(paddock_core::paste_paths::CONTROL_CHARACTER_NOTICE.to_string());
            cx.notify();
        })
        .detach();
        // 복사 안내는 상태 줄에 `COPY_NOTICE_DURATION` 동안만 보인다. 그 사이 새 복사가 오면 새 안내가 제 시간을 다시 채운다.
        cx.subscribe_in(&view, window, |this, _view, event: &crate::terminal::view::Copied, window, cx| {
            this.copy_notice_generation += 1;
            let generation = this.copy_notice_generation;
            this.copy_notice = Some((generation, event.notice.clone()));
            cx.notify();
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(COPY_NOTICE_DURATION).await;
                this.update(cx, |this, cx| {
                    let is_current = matches!(&this.copy_notice, Some((shown, _)) if *shown == generation);
                    if is_current {
                        this.copy_notice = None;
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        })
        .detach();
        // 터미널로 글자가 나가면(입력 방식 경로 포함) 탭 줄 초점은 풀린다.
        cx.subscribe_in(&view, window, move |this, _view, event: &crate::terminal::view::Typed, _window, cx| {
            this.files.focus_event(paddock_core::file_tree::ListFocusEvent::TextTyped);
            if let Some(input) = event.0 {
                this.note_terminal_input(terminal, input, cx);
            }
            this.leave_tab_bar(cx)
        })
        .detach();
        view
    }

    /// 터미널 경로 링크가 가리키는 파일을 연다. 줄 번호가 있으면 그 줄로 간다.
    pub(crate) fn open_terminal_link(
        &mut self,
        target: &crate::terminal_link::Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target.line {
            Some(line) => self.open_file_at(&target.path, usize::try_from(line).unwrap_or(1), window, cx),
            None => self.open_file(&target.path, window, cx),
        }
    }

    /// 저장된 소속을 되살린 뒤, 이미 소속이 정해진 터미널을 탭으로 붙인다(선택은 호출자가 정한다).
    fn attach_tab(
        &mut self,
        session: TerminalSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = self.view_of(&session, window, cx);
        let (daemon, id) = (session.daemon.clone(), session.id);
        self.workspace.attach(&daemon, id, TabContent { session, view });
    }

    /// 데몬이 준비되었을 때만 그 실행 파일(새 터미널·계정 바꾸기가 데몬에 연결할 때 쓴다).
    pub(crate) fn daemon_exe_if_ready(&self) -> Option<PathBuf> {
        match (&self.daemon_exe, &self.phase) {
            (Some(exe), Phase::Ready) => Some(exe.clone()),
            _ => None,
        }
    }

    /// 터미널이 탭에서 빠졌을 때(닫힘·다른 터미널로 교체) 창이 그 번호로 쥔 상태를 비운다.
    pub(crate) fn forget_terminal_state(
        &mut self,
        id: u32,
    ) {
        if paddock_core::terminal_find::bar_after_close(self.find.as_ref().map(|bar| bar.terminal), id).is_none() {
            self.find = None;
        }
        if self.row_drop.is_some_and(|(over, _)| over == id) {
            self.row_drop = None;
        }
        self.done.forget(id);
        self.seen_state_versions.remove(&id);
        self.forget_held(id);
        self.links.forget_terminal(id);
        self.watchdogs.forget_terminal(id);
    }

    /// 새 터미널을 `place`에 소속시켜 탭으로 더하고 선택한다.
    fn add_new_tab(
        &mut self,
        place: &NewPlace,
        split: Option<Orientation>,
        session: TerminalSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = self.view_of(&session, window, cx);
        let (daemon, id) = (session.daemon.clone(), session.id);
        // 죽은 데몬의 옛 번호와 같은 번호를 받은 새 터미널에는 옛 찾기 띠를 붙이지 않는다.
        self.find = self.find.take().filter(|bar| bar.terminal != id);
        let name = self.workspace.next_name();
        let content = TabContent { session, view };
        self.reveal_selected.set(true);
        let before = self.snapshot_active();
        // 다른 데몬의 탭(죽은 데몬의 것)은 번호가 겹칠 수 있어 함께 정리된다. 그 세션은 이미 끊겨 있다.
        match split {
            Some(orientation) => drop(self.workspace.add_split(&daemon, id, &name, place, content, orientation)),
            None => drop(self.workspace.add(&daemon, id, &name, place, content)),
        }
        // 사용자가 새로 연 터미널이 선택되므로 터미널이 활성이고 포커스도 그쪽으로 간다.
        self.settle_active(before, true);
        // 데몬이 바뀌어 쫓겨난 터미널 중 분리 창이 열려 있던 것은 그 창도 닫는다(번호가 새 터미널에 다시 쓰여도 옛 창이 남지 않게).
        self.prune_detached_windows(cx);
    }

    /// 활성 탭에 키 입력을 준다: 파일 탭이 활성이면 그 내용(텍스트 보기), 아니면 선택한 터미널. 받을 곳이 없으면 창 자신이 포커스를 쥔다.
    pub(crate) fn focus_selected(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 키 입력을 터미널·편집기로 돌려주면 파일 목록은 키를 받지 않는다(F2·Ctrl+V는 다시 터미널의 것이다).
        self.files.focus_event(paddock_core::file_tree::ListFocusEvent::KeysReturned);
        if self.file_active() {
            let handle = self
                .selected_file_key()
                .and_then(|key| self.file_views.get(&key))
                .and_then(|content| content.focus_handle(cx));
            window.focus(handle.as_ref().unwrap_or(&self.focus), cx);
        } else {
            // 선택이 다른 창에 있는 터미널이면(묶음의 탭이 모두 분리됨) 그 보기는 이 창에 없으므로 이 창이 자기 포커스를 쥔다.
            let selected = self
                .workspace
                .selected()
                .filter(|id| !self.workspace.is_detached(*id))
                .and_then(|id| self.workspace.tab(id));
            match selected {
                Some(tab) => window.focus(&tab.content.view.focus_handle(cx), cx),
                None => window.focus(&self.focus, cx),
            }
        }
    }

    /// 탭 순서·이름·선택을 state.json에 남긴다. 저장하지 못해도 앱은 계속 일한다.
    ///
    /// 터미널을 되살리기 전(연결 중·안내 단계)에는 탭이 비어 있어 저장하지 않는다. 저장하면 이전 상태를 빈 목록으로 잃는다.
    pub(crate) fn persist(&self) {
        if may_save_state_on_close(matches!(self.phase, Phase::Ready))
            && let Err(error) = state_store::save(&self.state_to_save())
        {
            app_log::event(&format!("could not save state.json: {error}"));
        }
    }

    /// state.json에 저장할 상태: 작업 공간의 상태에 창이 쥔 Work·파일 목록 구획 접힘을 더한 것.
    fn state_to_save(&self) -> paddock_core::session_state::SessionState {
        let mut state = self.workspace.to_state();
        state.work_collapsed = !self.work_expanded;
        state.files_collapsed = !self.files.files_expanded;
        state.usage_selection = self.usage.selection_to_store();
        state.stopped_by_user = self.stopped_by_user;
        state
    }

    pub(crate) fn select_tab(
        &mut self,
        id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.select(id) {
            self.flush_auto_save(cx);
            self.tab_bar_focused = false;
            self.set_active(Active::Terminal);
            // 사용자가 직접 고른 터미널은 확인한 것이다.
            self.done.acknowledge(id);
            self.focus_selected(window, cx);
            self.persist();
            cx.notify();
        }
    }

    pub(crate) fn step_tab(
        &mut self,
        target: TabTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let order = self.workspace.tab_order();
        let next = self.active_tab().and_then(|current| tab_target(&order, &current, target).copied());
        if let Some(next) = next {
            self.flush_auto_save(cx);
            self.activate_tab(next);
            // 키보드로 옮긴 탭은 가려져 있으면 보이는 곳으로 스크롤한다(마우스로 고른 탭은 그 자리에 있다).
            self.reveal_selected.set(true);
            self.focus_selected(window, cx);
            self.persist();
            cx.notify();
        }
    }

    /// 지금 키를 받는 탭. 보이는 터미널이 없으면 None이다.
    fn active_tab(&self) -> Option<TabRef> {
        match (self.file_active(), self.workspace.file_pane()) {
            (true, Some(pane)) => Some(TabRef::File(pane.selected)),
            _ => self.workspace.selected().map(TabRef::Terminal),
        }
    }

    /// `tab`을 활성으로 만든다(선택 기록과 읽음 표시까지). 포커스와 저장은 호출자가 한다.
    pub(crate) fn activate_tab(
        &mut self,
        tab: TabRef,
    ) {
        match tab {
            TabRef::Terminal(id) => {
                if self.workspace.select(id) {
                    self.done.acknowledge(id);
                    self.set_active(Active::Terminal);
                }
            }
            TabRef::File(index) => {
                if let Some(key) = self.workspace.view_key()
                    && self.workspace.select_file(&key, index)
                {
                    self.set_active(Active::File(key));
                }
            }
        }
    }

    /// 파일 탭이 키를 받고 있는지. 보는 묶음이 바뀌었거나 파일 칸이 없어졌으면 거짓이다.
    pub(crate) fn file_active(&self) -> bool {
        match &self.active {
            Active::File(key) => {
                self.workspace.view_key().as_ref() == Some(key) && self.workspace.files().get(key).is_some()
            }
            Active::Terminal => false,
        }
    }

    /// 포커스를 쥔 터미널(탭 줄이 `Focused`로 강조하는 탭). 파일 탭이 활성이면 없다.
    pub(crate) fn focused_terminal(&self) -> Option<u32> {
        if self.file_active() { None } else { self.workspace.selected() }
    }

    /// `tab`이 지금 키를 받는 탭인지.
    pub(crate) fn is_active_tab(
        &self,
        tab: TabRef,
    ) -> bool {
        self.active_tab() == Some(tab)
    }

    /// 키를 받는 탭을 정하고, 보이는 묶음에서 마지막으로 활성이었던 쪽으로 기억한다.
    pub(crate) fn set_active(
        &mut self,
        active: Active,
    ) {
        if let Some(key) = self.workspace.view_key() {
            self.file_active_memory.insert(key, matches!(active, Active::File(_)));
        }
        self.active = active;
    }

    /// 터미널 선택이 바뀔 수 있는 연산 앞의 상태.
    pub(crate) fn snapshot_active(&self) -> ActiveSnapshot {
        ActiveSnapshot { was_file_active: self.file_active(), group_ids: self.workspace.view_ids() }
    }

    /// 터미널 선택이 바뀔 수 있는 연산(새 터미널·닫기·폴더로 올리기) 뒤 어느 탭이 활성인지 `file_stays_active` 규칙 하나로 정한다.
    /// 묶음 이름표가 바뀌어도(`follow_groups`가 파일 칸을 옮긴 뒤) 같은 묶음이면 그 묶음의 파일 칸을 가리킨다.
    pub(crate) fn settle_active(
        &mut self,
        before: ActiveSnapshot,
        user_chose_terminal: bool,
    ) {
        let key = self.workspace.view_key();
        let selected = self.workspace.selected();
        let has_pane = key.as_ref().is_some_and(|key| self.workspace.files().get(key).is_some());
        let change = SelectionChange {
            was_file_active: before.was_file_active,
            user_chose_terminal,
            same_group: selected.is_some_and(|id| before.group_ids.contains(&id)),
            remembered_file_active: key.as_ref().is_some_and(|key| self.file_active_memory.get(key) == Some(&true)),
            has_pane,
        };
        let next = match (file_stays_active(&change), key) {
            (true, Some(key)) => Active::File(key),
            _ => Active::Terminal,
        };
        self.set_active(next);
    }

    /// `Ctrl+Shift+W`: 활성 탭을 닫는다. 파일 탭이면 바로 닫고, 터미널이면 닫기 확인 규칙을 따른다.
    fn close_active_tab(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.active_tab() {
            Some(TabRef::File(index)) => self.close_file_tab(index, window, cx),
            Some(TabRef::Terminal(id)) => self.request_close(id, window, cx),
            None => {}
        }
    }

    /// 요청대로 새 터미널을 열어 `place`의 새 탭으로 선택한다. 연결은 다른 스레드에서 한다.
    pub(crate) fn open_terminal(
        &mut self,
        want: Want,
        place: NewPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_terminal_arranged(want, place, None, window, cx);
    }

    /// `open_terminal`과 같되 `split`이 있으면 선택한 터미널의 옆(가로)·아래(세로) 새 칸에 둔다.
    fn open_terminal_arranged(
        &mut self,
        want: Want,
        place: NewPlace,
        split: Option<Orientation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_terminal_then(want, place, split, |_, _, _, _| {}, window, cx);
    }

    /// `open_terminal_arranged`와 같되 터미널이 열려 탭이 된 뒤 `on_done`이 새 터미널 번호로 한 번 불린다. 열기에 실패하면 번호 없이(None) 불린다.
    /// 다른 터미널로 보낼 글을 새 터미널에 맡기는 쪽이 쓴다. 데몬이 아직 준비되지 않아 열기를 시작하지 못하면 상태 줄에 알리고
    /// `on_done`은 부르지 않으며 false를 돌려준다.
    pub(crate) fn open_terminal_then(
        &mut self,
        want: Want,
        place: NewPlace,
        split: Option<Orientation>,
        on_done: impl FnOnce(&mut Self, Option<u32>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let is_started = self.daemon_exe_if_ready().is_some();
        if let (Some(daemon_exe), Phase::Ready) = (self.daemon_exe.clone(), &self.phase) {
            self.status = None;
            // 계정 터미널은 `Claude · Main`처럼 자기 이름을 갖고, 일반 터미널은 `terminal N`이 붙는다.
            let title = want.title().map(str::to_string);
            cx.spawn_in(window, async move |this, cx| {
                let result = cx.background_executor().spawn(async move { open_new_terminal(&daemon_exe, want) }).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    match result {
                        Ok(session) => {
                            let id = session.id;
                            this.add_new_tab(&place, split, session, window, cx);
                            if let (Some(title), Some(id)) = (title, this.workspace.selected()) {
                                this.workspace.rename(id, &title);
                            }
                            this.focus_selected(window, cx);
                            this.persist();
                            on_done(this, Some(id), window, cx);
                        }
                        Err(error) => {
                            this.status = Some(format!("Could not open a terminal: {error}"));
                            on_done(this, None, window, cx);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.status = Some("Paddock is still starting. Try again in a moment.".to_string());
            cx.notify();
        }
        is_started
    }

    /// Work 머리의 ＋·▾: 새 Unassigned 묶음을 `environment`(없으면 기본 환경)로 홈에서 연다.
    pub(crate) fn new_terminal_in_new_group(
        &mut self,
        environment: Option<Environment>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let want = match environment {
            Some(environment) => Want::New {
                shell: environment.shell.to_string(),
                cwd: None,
                wsl_distribution: environment.wsl_distribution,
            },
            None => new_terminal_want(),
        };
        self.open_terminal(want, NewPlace::NewGroup, window, cx);
    }

    /// 폴더 행의 ＋: 그 작업 폴더에서 새 터미널을 연다(WSL 폴더는 그 배포판으로).
    pub(crate) fn new_terminal_in_folder(
        &mut self,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let want = folder_want(&key, &default_shell());
        self.open_terminal(want, NewPlace::Folder(key), window, cx);
    }

    /// 탭 줄의 ＋·`Ctrl+Shift+T`·``Ctrl+` ``: 지금 보는 화면의 자리에 새 터미널을 연다.
    /// 작업 폴더가 보이면 그 폴더, Unassigned 묶음이 보이면 그 묶음, 아무것도 없으면 새 묶음이다.
    pub(crate) fn new_terminal_here(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.workspace.new_place() {
            NewPlace::Folder(key) => self.new_terminal_in_folder(key, window, cx),
            NewPlace::Group(root) => self.open_terminal(new_terminal_want(), NewPlace::Group(root), window, cx),
            NewPlace::NewGroup => self.new_terminal_in_new_group(None, window, cx),
        }
    }

    /// `Ctrl+Shift+C`·`Ctrl+\`·`Ctrl+Shift+5`(옆 칸)·``Ctrl+Shift+` ``(아래 칸)와 탭 줄 오른쪽 단추:
    /// 지금 보는 자리에 새 터미널을 선택한 터미널의 옆·아래 새 칸으로 연다. 보이는 터미널이 없으면 그냥 새 터미널이다.
    pub(crate) fn split_selected(
        &mut self,
        orientation: Orientation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.selected().is_none() {
            self.new_terminal_here(window, cx);
        } else {
            let place = self.workspace.new_place();
            let want = match &place {
                NewPlace::Folder(key) => folder_want(key, &default_shell()),
                NewPlace::Group(_) | NewPlace::NewGroup => new_terminal_want(),
            };
            self.open_terminal_arranged(want, place, Some(orientation), window, cx);
        }
    }

    /// `Ctrl+B`와 탭 줄 왼쪽 단추: 왼쪽 사이드바(Work 목록)를 접거나 펼친다. 터미널과 선택은 그대로다.
    pub(crate) fn toggle_sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let collapsed = !self.workspace.sidebar_collapsed();
        if collapsed {
            // 빠른 설정은 사이드바의 보기 줄에서 열렸으므로 사이드바와 함께 닫는다.
            self.quick = QuickState::default();
        }
        self.workspace.set_sidebar_collapsed(collapsed);
        self.persist();
        self.focus_selected(window, cx);
        cx.notify();
    }

    /// 파일 목록이 가리킬 폴더: 보이는 작업 폴더, 없으면 선택한 터미널의 현재 폴더, 그것도 없으면 묶음 시작 터미널의 현재 폴더.
    /// 홈 폴더와 파일 시스템 루트는 목록을 보이지 않는다.
    pub(crate) fn files_folder_now(&self) -> Option<String> {
        let selected = self.workspace.selected()?;
        let work = self.workspace.work();
        let cwd_of = |id: u32| {
            self.workspace
                .tab(id)
                .and_then(|tab| tab.content.session.grid.shared.state.lock().ok().and_then(|state| state.clone()))
                .and_then(|state| state.cwd)
        };
        let selected_cwd = cwd_of(selected);
        let group_root_cwd = work.group_of(selected).and_then(cwd_of);
        let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).ok();
        files_folder(work.folder_of(selected), selected_cwd.as_deref(), group_root_cwd.as_deref(), home.as_deref())
    }

    /// 파일 목록이 읽고 감시할 폴더를 지금 상태에 맞추고, 도착한 읽기 결과를 반영한다. 화면에 보이는 것이 바뀌었으면 true다.
    ///
    /// 목록은 사이드바가 보이고 구획이 펼쳐져 있을 때만 읽는다 — 가려진 동안은 폴더를 읽지도 감시하지도 않는다.
    /// 사이드바가 접혀 있는 동안에도 목록이 가리키는 폴더와 펼친 폴더는 기억한다.
    fn sync_files(
        &mut self,
        window: &Window,
    ) -> bool {
        self.files.set_window_visible(window.is_visible());
        let ready = matches!(self.phase, Phase::Ready);
        let sidebar_shown = ready && !self.workspace.sidebar_collapsed();
        let folder = if ready { self.files_folder_now() } else { None };
        let visible = sidebar_shown && self.files.files_expanded;
        let now = Instant::now();
        self.git.show(folder.as_deref(), now);
        let changed = self.files.show(folder, visible);
        let polled = self.files.poll();
        // WSL 폴더의 9P 수정 시각 비교가 폴더 안 변경을 봤다: Git 표시를 다시 읽을 사건이다.
        if self.files.take_change_seen() {
            self.git.note(crate::git::gate::Trigger::Change, now);
        }
        polled || changed
    }

    /// Work 머리줄의 접기 표지: 목록을 접으면 머리줄만 남고 파일 목록 구획이 그 자리를 쓴다.
    pub(crate) fn toggle_work_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.work_expanded = !self.work_expanded;
        self.persist();
        self.focus_selected(window, cx);
        cx.notify();
    }

    /// 파일 목록 머리줄의 접기 표지: 구획을 접으면 폴더를 읽지 않는다.
    pub(crate) fn toggle_files_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.files.files_expanded = !self.files.files_expanded;
        self.sync_files(window);
        self.focus_selected(window, cx);
        cx.notify();
    }

    /// 폴더 행을 눌렀을 때: 접거나 펼친다.
    pub(crate) fn toggle_files_dir(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.files.toggle_dir(path);
        self.focus_selected(window, cx);
        cx.notify();
    }

    /// 머리줄의 새로 고침: 읽어 둔 목록을 버리고 디스크에서 다시 읽는다.
    pub(crate) fn refresh_files(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.files.refresh();
        self.focus_selected(window, cx);
        cx.notify();
    }

    /// 파일 목록 행의 우클릭 메뉴를 `position`(창 안 좌표)에 연다.
    pub(crate) fn open_entry_menu(
        &mut self,
        path: &str,
        is_dir: bool,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_menu(MenuKind::Entry { path: path.to_string(), is_dir }, position, window, cx);
    }

    /// 파일 관리자에서 항목을 보여 준다. 셸을 거치지 않고 인자 배열로 띄우며 콘솔 창을 만들지 않는다.
    pub(crate) fn reveal_in_system(
        &mut self,
        path: &str,
    ) {
        let (program, args) = reveal_command(std::env::consts::OS, path);
        self.spawn_external(&program, &args, "open the file manager");
    }

    /// 바깥 프로그램을 띄운다. 인자 배열로 직접 실행하고(셸 미경유) Windows에서는 콘솔 창을 만들지 않으며,
    /// 띄우지 못하면 상태 줄에 `Could not <action>: <이유>`를 알린다.
    pub(crate) fn spawn_external(
        &mut self,
        program: &str,
        args: &[String],
        action: &str,
    ) {
        let mut command = std::process::Command::new(program);
        command.args(args);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        match command.spawn() {
            // 띄운 프로그램이 끝난 뒤 좀비로 남지 않도록 다른 스레드가 거둔다.
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            Err(error) => self.status = Some(format!("Could not {action}: {error}")),
        }
    }

    /// 새 파일·새 폴더 창을 연다. `parent`가 없으면 머리줄 단추가 만드는 자리(마지막으로 펼친 폴더 또는 목록 폴더 맨 위)다.
    pub(crate) fn begin_new_entry(
        &mut self,
        parent: Option<String>,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(parent) = parent.or_else(|| self.files.creation_folder()) {
            self.settle_composition(window, cx);
            let input = cx.new(|cx| InputState::new(window, cx));
            cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } if this.entry_input.as_ref() == Some(input) => {
                    this.commit_new_entry(window, cx)
                }
                InputEvent::Change => cx.notify(),
                _ => {}
            })
            .detach();
            self.entry_input = Some(input.clone());
            self.overlay = Overlay::NewEntry { parent, is_dir };
            self.menu = None;
            self.quick = QuickState::default();
            self.remember_choice = false;
            input.update(cx, |state, cx| state.focus(window, cx));
            cx.notify();
        }
    }

    /// 새 파일·새 폴더 창의 이름 검사 결과.
    pub(crate) fn entry_name_check(
        &self,
        cx: &gpui_kit::App,
    ) -> EntryNameCheck {
        self.entry_input.as_ref().map_or(EntryNameCheck::Empty, |input| validate_entry_name(&input.read(cx).value()))
    }

    /// 입력한 이름으로 항목을 만들고 창을 닫는다. 이름이 규칙에 맞지 않으면 아무것도 하지 않는다.
    /// 만들기는 다른 스레드에서 하고, 같은 이름이 있으면 상태 줄에 알린다.
    pub(crate) fn commit_new_entry(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let (Overlay::NewEntry { parent, is_dir }, Some(input)) = (self.overlay.clone(), self.entry_input.clone())
            && self.entry_name_check(cx) == EntryNameCheck::Valid
        {
            let typed = input.read(cx).value().to_string();
            // 입력 방식이 마지막 글자의 확정을 창이 닫힌 뒤 터미널에 뒤늦게 알려도 PTY로 가지 않게 기억한다.
            self.already_sent.note_commit_elsewhere(&typed);
            self.entry_input = None;
            self.overlay = Overlay::None;
            self.status = None;
            self.focus_selected(window, cx);
            cx.spawn_in(window, async move |this, cx| {
                let created = {
                    let (parent, name) = (parent.clone(), typed.clone());
                    cx.background_executor()
                        .spawn(async move { crate::files::create_entry(&parent, &name, is_dir) })
                        .await
                };
                let _ = this.update_in(cx, |this, _window, cx| {
                    match created {
                        Ok(path) => this.files.show_added(&parent, is_dir.then_some(path.as_str())),
                        Err(message) => this.status = Some(message),
                    }
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
        }
    }

    /// 칸 경계 끌기를 시작한다. 끌기 시작 때의 비율과 그 분할의 길이를 기억한다.
    pub(crate) fn begin_divider_drag(
        &mut self,
        start: DividerStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (width, height) = self.body_size.get();
        let layout = self.workspace.view_layout();
        let found = layout.as_ref().and_then(|layout| {
            let extent = layout.extent_at(&start.path, width, height)?;
            let sizes = layout.sizes_at(&start.path)?;
            Some((extent, sizes))
        });
        if let Some(((extent_width, extent_height), sizes)) = found {
            let extent = match start.orientation {
                Orientation::Horizontal => extent_width,
                Orientation::Vertical => extent_height,
            };
            self.divider_drag = Some(DividerDrag { start, sizes, extent });
            self.focus_selected(window, cx);
            cx.notify();
        }
    }

    /// 터미널 배치와 파일 칸 사이의 경계 끌기를 시작한다. 기준은 두 칸을 합친 본문 폭과 그때의 폭 비율이다.
    pub(crate) fn begin_file_divider_drag(
        &mut self,
        position: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ratio = self.workspace.file_pane().map(|pane| f64::from(pane.ratio));
        let extent = self.file_body_width.get();
        if let Some(ratio) = ratio
            && extent > 0.0
        {
            let start =
                DividerStart { path: Vec::new(), index: 0, orientation: Orientation::Horizontal, position, file: true };
            self.divider_drag = Some(DividerDrag { start, sizes: vec![1.0 - ratio, ratio], extent });
            self.focus_selected(window, cx);
            cx.notify();
        }
    }

    /// 파일 칸 경계를 끌고 있는지(강조 표시용).
    pub(crate) fn file_divider_is_dragged(&self) -> bool {
        self.divider_drag.as_ref().is_some_and(|drag| drag.start.file)
    }

    /// 끌고 있는 칸 경계가 `path`의 `index`번째 경계인지(강조 표시용).
    pub(crate) fn divider_is_dragged(
        &self,
        path: &[usize],
        index: usize,
    ) -> bool {
        self.divider_drag
            .as_ref()
            .is_some_and(|drag| !drag.start.file && drag.start.path == path && drag.start.index == index)
    }

    /// 마우스가 움직이면 끌고 있는 경계를 옮긴다. 이웃 두 칸이 크기를 주고받고 어느 칸도 최소 크기 밑으로 줄지 않는다.
    fn drag_divider(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.divider_drag = None;
        } else if let Some(drag) = &self.divider_drag
            && drag.extent > 0.0
        {
            let position = match drag.start.orientation {
                Orientation::Horizontal => f32::from(event.position.x),
                Orientation::Vertical => f32::from(event.position.y),
            };
            let delta = f64::from((position - drag.start.position) / drag.extent);
            let min_fraction = f64::from(crate::look::scaled(split::MIN_PANE_SIZE) / drag.extent);
            let sizes = drag_boundary(&drag.sizes, drag.start.index, delta, min_fraction);
            let (path, is_file) = (drag.start.path.clone(), drag.start.file);
            if is_file {
                // 파일 칸의 폭 비율은 두 칸 중 뒤쪽(파일 칸)의 몫이다.
                if let (Some(key), Some(ratio)) = (self.workspace.view_key(), sizes.get(1)) {
                    self.workspace.set_file_ratio(&key, *ratio as f32);
                }
            } else {
                self.workspace.resize_split(&path, sizes);
            }
            cx.notify();
        }
    }

    /// 마우스를 놓으면 끌기를 끝내고 바뀐 비율을 저장한다.
    fn end_divider_drag(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        if self.divider_drag.take().is_some() {
            self.persist();
            cx.notify();
        }
    }

    /// 사이드바 행을 눌렀을 때: 터미널 행은 그 터미널을, 묶음 행은 묶음에서 마지막으로 쓴 터미널을 선택한다.
    /// 그 터미널이 다른 창에 있으면 선택하지 않고 그 창을 앞으로 가져온다.
    pub(crate) fn select_row(
        &mut self,
        target: RowTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = match target {
            RowTarget::Terminal(id) => Some(id),
            RowTarget::Group(root) => {
                self.workspace.work().groups.iter().find(|group| group.root == root).map(|group| group.last_used)
            }
        };
        match id {
            // 다른 창에 있는 터미널의 행·탭을 누르면 이 창의 선택을 바꾸지 않고 그 창을 앞으로 가져온다.
            Some(id) if self.workspace.is_detached(id) => self.activate_detached(id, cx),
            Some(id) => self.select_tab(id, window, cx),
            None => {}
        }
    }

    /// 작업 폴더 행을 접거나 펼친다.
    pub(crate) fn toggle_folder(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let expanded =
            self.workspace.work().folders.iter().find(|folder| folder.key == key).map(|folder| folder.expanded);
        if let Some(expanded) = expanded {
            self.workspace.work_mut().set_expanded(key, !expanded);
            self.persist();
            self.focus_selected(window, cx);
            cx.notify();
        }
    }

    /// 저장소 묶음 행을 접고 펼친다. 저장된 펼침을 뒤집는다 — 현재 터미널 때문에 억지로 펼쳐 보이는 상태가 아니라 저장된 값 기준이다.
    pub(crate) fn toggle_repo(
        &mut self,
        repo: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let expanded = self.workspace.work().repo_expanded(repo);
        self.workspace.work_mut().set_repo_expanded(repo, !expanded);
        self.persist();
        self.focus_selected(window, cx);
        cx.notify();
    }

    /// `Show N more`: 그 폴더의 터미널을 한도 없이 모두 보인다.
    pub(crate) fn show_more(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_all.insert(folder.to_string());
        self.focus_selected(window, cx);
        cx.notify();
    }

    /// 탭 줄 위 단추(계정 고르기·가지 단추)에서 여는 메뉴의 세로 시작 자리: 탭 줄 바로 아래에 놓아 단추를 가리지 않는다.
    pub(crate) fn tab_bar_menu_position(
        &self,
        position: gpui_kit::Point<gpui_kit::Pixels>,
    ) -> gpui_kit::Point<gpui_kit::Pixels> {
        let titlebar_height = if cfg!(windows) { paddock_core::theme::titlebar::HEIGHT } else { 0.0 };
        let below_tab_bar =
            crate::look::scaled(titlebar_height + tab::BAR_HEIGHT + paddock_core::theme::menu::ANCHOR_GAP);
        gpui_kit::point(position.x, position.y.max(gpui_kit::px(below_tab_bar)))
    }

    /// 메뉴를 `position`(창 안 좌표)에 연다. 실제 항목 폭·높이 기준으로 창 오른쪽·아래 끝 여백 안에 들어오도록 당긴다.
    pub(crate) fn open_menu(
        &mut self,
        kind: MenuKind,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.menu_entries(&kind);
        let header = match &kind {
            MenuKind::AccountSwitch(switch) => Some(switch_hint(switch, &self.registered_accounts())),
            _ => None,
        };
        let note = match &kind {
            MenuKind::Folder(key) => Some(folder_note(self.workspace.work().terminals_of(key).len())),
            _ => None,
        };
        let viewport = window.viewport_size();
        let panel = (
            crate::look::scaled(panel_width(&kind, &items, header, note.as_deref())),
            crate::look::scaled(panel_height_for(&items, header.is_some(), note.is_some())),
        );
        let margin = crate::look::scaled(paddock_core::theme::menu::SCREEN_MARGIN);
        let (x, y, width, max_height) = menu_rect(
            (f32::from(viewport.width), f32::from(viewport.height)),
            (f32::from(position.x), f32::from(position.y)),
            panel,
            margin,
        );
        self.quick = QuickState::default();
        self.tab_bar_focused = false;
        self.menu =
            Some(ContextMenu { x, y, width, max_height, kind, nav: paddock_core::menu_nav::MenuNav::default() });
        cx.notify();
    }

    pub(crate) fn close_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.menu.take().is_some() {
            self.focus_selected(window, cx);
            cx.notify();
        }
    }

    /// 메뉴에서 고른 항목을 실행한다.
    pub(crate) fn run_menu_action(
        &mut self,
        action: MenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (menu_x, menu_y) = self.menu.as_ref().map_or((0.0, 0.0), |menu| (menu.x, menu.y));
        self.menu = None;
        match action {
            MenuAction::RenameTerminal(id) => self.begin_rename(RenameTarget::Terminal(id), window, cx),
            MenuAction::CloseTerminal(id) => self.request_close(id, window, cx),
            MenuAction::CloseGroup(root) => self.request_close_group(root, window, cx),
            MenuAction::NewInFolder(key) => self.new_terminal_in_folder(key, window, cx),
            MenuAction::RenameFolder(key) => self.begin_rename(RenameTarget::Folder(key), window, cx),
            MenuAction::RemoveFolder(key) => self.request_remove_folder(key, window, cx),
            MenuAction::NewInEnvironment(index) => {
                let environment = available_environments().get(index).cloned();
                self.new_terminal_in_new_group(environment, window, cx);
            }
            MenuAction::NewPlain(place) => self.open_plain_terminal(place, window, cx),
            MenuAction::NewAccount { id, place } => self.open_account_terminal(&id, place, window, cx),
            MenuAction::ManageAccounts => self.open_accounts(window, cx),
            MenuAction::ContinueWith { terminal, id } => self.switch_terminal_account(terminal, &id, window, cx),
            MenuAction::StartHere { terminal, id } => self.start_account_here(terminal, &id, window, cx),
            MenuAction::OpenNewTerminalMenu(place) => {
                let at = gpui_kit::point(gpui_kit::px(menu_x), gpui_kit::px(menu_y));
                self.open_new_terminal_menu(place, at, true, window, cx)
            }
            MenuAction::Noop => {}
            MenuAction::NewEntryIn { parent, is_dir } => self.begin_new_entry(Some(parent), is_dir, window, cx),
            MenuAction::Reveal(path) => self.reveal_in_system(&path),
            MenuAction::OpenFile(path) => self.open_file(&path, window, cx),
            // 다른 창에 있는 터미널의 `Show to the Side`는 이 창의 옆 칸으로 되돌리는 길이다.
            MenuAction::ShowBeside(id) if self.workspace.is_detached(id) => self.move_back_beside(id, window, cx),
            MenuAction::ShowBeside(id) => self.show_beside_terminal(id, window, cx),
            MenuAction::PasteInto { path, is_dir } => {
                self.files.select_row(&path);
                self.paste_into_files(Some((path, is_dir)), window, cx)
            }
            MenuAction::RenameEntry { path, is_dir } => {
                self.begin_rename(RenameTarget::Entry { path, is_dir }, window, cx)
            }
            MenuAction::EditorCut => {
                self.editor_clipboard_action(Box::new(gpui_kit::component::input::Cut), window, cx)
            }
            MenuAction::EditorCopy => {
                self.editor_clipboard_action(Box::new(gpui_kit::component::input::Copy), window, cx)
            }
            MenuAction::EditorPaste => {
                self.editor_clipboard_action(Box::new(gpui_kit::component::input::Paste), window, cx)
            }
            MenuAction::AddReviewNote => {
                self.begin_review_note(window, cx);
            }
            MenuAction::SendReviewNotes => {
                let at = gpui_kit::point(gpui_kit::px(menu_x), gpui_kit::px(menu_y));
                self.send_review_notes(at, window, cx)
            }
            MenuAction::ClearReviewNotes => self.clear_review_notes(cx),
            MenuAction::SendNotesTo(id) => self.send_notes_to(id, window, cx),
            MenuAction::MoveToNewWindow(id) => self.move_to_new_window(id, None, window, cx),
            MenuAction::MoveBack(id) => self.move_back(id, None, window, cx),
            MenuAction::MoveFileToNewWindow(index) => {
                if let Some(group) = self.workspace.view_key() {
                    self.move_file_to_new_window(group, index, None, window, cx);
                }
            }
            MenuAction::CloseFileTab(index) => self.close_file_tab(index, window, cx),
            MenuAction::Checkout(name) => self.scm_checkout(&name, window, cx),
            MenuAction::NewBranch => self.begin_new_branch(window, cx),
        }
        cx.notify();
    }

    /// 이름 바꾸기 창을 연다. 입력칸에는 지금 이름이 전체 선택된 채 들어 있다.
    /// 터미널에서 한글을 조합하던 중이면, 입력칸이 열리기 전에 그 글자를 터미널로 확정한다. 입력칸을 여는 모든 경로가 이 함수 하나를 지난다.
    ///
    /// 운영체제 입력기의 조합을 먼저 끝내고(그 글자는 입력기가 터미널의 입력 처리기로 보낸다), 앱이 쥔 조합 기억도 비운다.
    /// 그러지 않으면 입력기가 조합을 새 입력칸에 확정해 이름 앞에 끼어든다.
    pub(crate) fn settle_composition(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::platform_keys::complete_composition(window);
        if let Some(tab) = self.workspace.selected().and_then(|id| self.workspace.tab(id)) {
            tab.content.view.update(cx, |view, cx| view.flush_composition(cx));
        }
    }

    pub(crate) fn begin_rename(
        &mut self,
        target: RenameTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = match &target {
            RenameTarget::Terminal(id) => self.workspace.name(*id).to_string(),
            RenameTarget::Folder(key) => {
                let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).ok();
                folder_name(key, self.workspace.work().folder_label(key), home.as_deref())
            }
            RenameTarget::Entry { path, .. } => file_name_of(path),
        };
        // 파일 이름은 확장자 앞까지만 골라 두고(확장자는 그대로 두는 일이 많다), 그 밖의 이름은 전체를 고른다.
        let selection = match &target {
            RenameTarget::Entry { is_dir, .. } => Some(initial_selection(&initial, *is_dir)),
            _ => None,
        };
        self.settle_composition(window, cx);
        let input = cx.new(|cx| InputState::new(window, cx).default_value(initial));
        cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } if this.rename_input.as_ref() == Some(input) => {
                this.commit_rename(window, cx)
            }
            // 이름 바꾸기 창의 이유 줄·OK 단추가 입력을 따라가도록 다시 그린다.
            InputEvent::Change => cx.notify(),
            _ => {}
        })
        .detach();
        self.rename_input = Some(input.clone());
        self.overlay = Overlay::Rename(target);
        self.remember_choice = false;
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            match selection {
                Some(range) => state.set_selected_range(range, cx),
                None => state.select_all(window, cx),
            }
        });
        cx.notify();
    }

    /// 입력칸의 이름을 적용하고 창을 닫는다. 터미널 이름은 비우면 바꾸지 않고, 폴더 이름은 비우면 폴더 이름으로 돌아간다.
    pub(crate) fn commit_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let (Overlay::Rename(target), Some(input)) = (self.overlay.clone(), self.rename_input.clone()) {
            let typed = input.read(cx).value().to_string();
            // 파일·폴더 이름이 규칙에 어긋나면 창을 닫지 않는다(이유 줄이 보이고 OK는 흐리다).
            let blocked =
                matches!(target, RenameTarget::Entry { .. }) && validate_entry_name(&typed) != EntryNameCheck::Valid;
            if !blocked {
                // 입력 방식이 마지막 글자의 확정을 창이 닫힌 뒤 터미널에 뒤늦게 알려도 PTY로 가지 않게 기억한다.
                self.already_sent.note_commit_elsewhere(&typed);
                let name = typed.trim().to_string();
                match target {
                    RenameTarget::Terminal(id) if !name.is_empty() => self.workspace.rename(id, &name),
                    RenameTarget::Terminal(_) => {}
                    RenameTarget::Folder(key) => self.workspace.work_mut().set_folder_label(&key, &name),
                    // 디스크의 이름 바꾸기는 입력한 그대로 한다(앞뒤 빈칸도 이름의 일부다).
                    RenameTarget::Entry { path, .. } => self.rename_entry_to(path, typed, window, cx),
                }
                self.rename_input = None;
                self.overlay = Overlay::None;
                self.persist();
                self.focus_selected(window, cx);
                cx.notify();
            }
        }
    }

    /// Unassigned 묶음을 닫으려 한다. 살아 있는 셸이 있으면 닫을 터미널 수를 보이며 확인을 묻는다.
    pub(crate) fn request_close_group(
        &mut self,
        root: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self.workspace.work().group_members(root);
        let any_alive = ids.iter().any(|id| !self.is_exited(*id));
        let n_unsaved = self.n_unsaved_in(&GroupKey::Group(root));
        if needs_close_prompt(any_alive, n_unsaved) {
            if !ids.is_empty() {
                self.open_overlay(Overlay::CloseGroup(root), window, cx);
            }
        } else {
            self.close_group(root, window, cx);
        }
    }

    pub(crate) fn close_group(
        &mut self,
        root: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for id in self.workspace.work().group_members(root) {
            self.close_terminal(id, window, cx);
        }
    }

    /// 작업 폴더를 목록에서 빼려 한다. 디스크의 폴더는 그대로이고 그 폴더의 터미널은 닫힌다.
    fn request_remove_folder(
        &mut self,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self.workspace.work().terminals_of(&key);
        let any_alive = ids.iter().any(|id| !self.is_exited(*id));
        let n_unsaved = self.n_unsaved_in(&GroupKey::Folder(key.clone()));
        if needs_close_prompt(any_alive, n_unsaved) {
            self.open_overlay(Overlay::RemoveFolder(key), window, cx);
        } else {
            self.remove_folder(&key, window, cx);
        }
    }

    pub(crate) fn remove_folder(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 터미널을 하나씩 닫으면 선택이 곧 닫힐 터미널로 옮겨 다니므로, 뺀 뒤 갈 터미널을 먼저 정해 둔다.
        let next = self.workspace.work().clone().remove_folder(key, self.workspace.selected()).next;
        for id in self.workspace.work().terminals_of(key) {
            self.close_terminal(id, window, cx);
        }
        self.workspace.remove_folder(key);
        self.prune_file_views();
        self.show_all.remove(key);
        if let Some(next) = next.filter(|id| self.workspace.tab(*id).is_some()) {
            self.select_tab(next, window, cx);
        }
        self.persist();
        cx.notify();
    }

    /// 터미널 `id`를 닫으면 함께 닫히는 파일 탭 수. Unassigned 묶음의 마지막 터미널이면 그 묶음의 파일 탭이고, 아니면 0이다.
    pub(crate) fn files_closed_with(
        &self,
        id: u32,
    ) -> usize {
        let work = self.workspace.work();
        match work.group_of(id) {
            Some(root) if work.group_members(root).len() == 1 => {
                self.workspace.files().n_open_in(&GroupKey::Group(root))
            }
            _ => 0,
        }
    }

    fn is_exited(
        &self,
        id: u32,
    ) -> bool {
        self.workspace.tab(id).is_none_or(|tab| tab.content.session.grid.shared.exited.load(Ordering::Relaxed))
    }

    /// 터미널을 닫으려 한다. 셸이 살아 있으면 확인을 묻고, 이미 끝났으면 바로 닫는다.
    pub(crate) fn request_close(
        &mut self,
        id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let exited = self
            .workspace
            .tab(id)
            .is_none_or(|tab| tab.content.session.grid.shared.exited.load(std::sync::atomic::Ordering::Relaxed));
        if self.workspace.tab(id).is_some() {
            // 끝난 터미널이라도 함께 닫히는 파일 탭에 저장하지 않은 변경이 있으면 묻는다.
            if !needs_close_prompt(!exited, self.n_unsaved_closed_with(id)) {
                self.close_terminal(id, window, cx);
            } else {
                self.open_overlay(Overlay::CloseTerminal(id), window, cx);
            }
        }
    }

    /// 데몬에 종료를 요청하고 탭을 닫는다. 선택한 탭이었으면 가까운 탭으로 옮긴다.
    pub(crate) fn close_terminal(
        &mut self,
        id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.snapshot_active();
        if paddock_core::terminal_find::bar_after_close(self.find.as_ref().map(|bar| bar.terminal), id).is_none() {
            // 닫는 터미널의 찾기 띠는 같이 닫는다(번호가 다시 쓰여도 새 터미널에 옛 띠가 뜨지 않게).
            self.find = None;
        }
        if self.row_drop.is_some_and(|(over, _)| over == id) {
            self.row_drop = None;
        }
        if let Some(tab) = self.workspace.close(id) {
            // 다른 창에 있던 터미널이면 그 창도 닫는다(빈 창을 남기지 않는다).
            self.close_detached_window(id, cx);
            self.done.forget(id);
            self.seen_state_versions.remove(&id);
            self.forget_held(id);
            self.links.forget_terminal(id);
            self.watchdogs.forget_terminal(id);
            // 같은 묶음에 머물면(닫은 것이 선택한 터미널이든 시작 터미널이든) 파일 탭이 활성인 채로 둔다.
            self.settle_active(before, false);
            self.prune_file_views();
            let _ = tab.content.session.outbox.send(&Frame::json(kind::KILL, &Kill { id }));
            self.focus_selected(window, cx);
            self.persist();
            cx.notify();
        }
    }

    /// 종료 묻기에서 고른 선택을 따라 창을 닫는다. "Don't ask again"이 켜져 있으면 선택을 설정에 저장한다.
    pub(crate) fn choose_quit(
        &mut self,
        choice: OnQuit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remember_choice
            && let Err(error) = write_on_quit(choice)
        {
            app_log::event(&format!("could not save the quit setting: {error}"));
        }
        self.overlay = Overlay::None;
        if choice == OnQuit::Stop {
            self.stop_all();
        } else {
            self.persist();
        }
        self.quit_confirmed = true;
        self.save_window_placement(window);
        self.close_detached_windows(cx);
        window.remove_window();
        cx.notify();
    }

    /// 모든 터미널을 끝내도록 데몬에 종료를 요청한다. 앱이 곧 끝나므로 요청이 데몬에 쓰이기를 기다린다.
    ///
    /// 터미널을 하나씩 닫는 요청(`KILL`)이 아니라 데몬 종료를 쓴다: 터미널마다 닫는 요청을 보내는 것보다 한 번에 끝나고,
    /// 앱이 곧 끝나도 요청 하나만 데몬에 쓰이면 된다. 데몬 종료는 터미널 기록(화면·실행 정보)을 남기므로, 사용자가 끝낸 터미널이
    /// 다음 시작에 되살아나지 않도록 state.json에 `stopped_by_user` 표시를 먼저 저장한다. 다음 시작이 이 표시를 보고 기록 폴더를 지운다.
    /// 표시는 창이 쥐어, 종료 중 다른 저장이 일어나도 지워지지 않는다. 종료 요청이 실패해 같은 데몬이 살아 있으면 표시와 무관하게 그 터미널에 다시 붙는다.
    fn stop_all(&mut self) {
        self.stopped_by_user = true;
        self.persist();
        if let Some(tab) = self.workspace.tabs().first() {
            request_shutdown(&tab.content.session.outbox, KILL_FLUSH_WAIT);
        }
    }

    /// 빠른 설정의 `Quit and Stop All Terminals`: 설정(`onQuit`)과 무관하게 이번만 모든 터미널을 끝내고 앱을 닫는다. 설정은 그대로다.
    pub(crate) fn quit_and_stop_all(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quick = QuickState::default();
        match quit_and_stop_all_step(self.n_terminals()) {
            QuitStep::StopAll => self.stop_all(),
            QuitStep::Close | QuitStep::Keep | QuitStep::Prompt => self.persist(),
        }
        self.quit_confirmed = true;
        self.save_window_placement(window);
        self.close_detached_windows(cx);
        window.remove_window();
        cx.notify();
    }

    /// 창 닫기 요청을 처리한다. 닫아도 되면 true이고, 사용자에게 물어야 하면 묻기 창을 띄우고 false다.
    pub(crate) fn on_close_requested(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // 저장하지 않은 파일이 있으면 터미널 종료 묻기보다 먼저 저장 여부를 묻는다(저장하거나 버리기로 한 뒤에는 건너뛴다).
        // 자동 저장이 켜져 있으면 묻지 않고 모두 저장하며, 다 저장되면 `finish_save`가 창 닫기를 잇는다. 저장을 보낼 수 없을 때만 묻는다.
        let asks_unsaved = !self.quit_confirmed && !self.quit_unsaved_resolved && !self.unsaved.is_empty();
        let saves_then_closes = asks_unsaved && self.editor_settings.auto_save && self.start_quit_saving(cx);
        if asks_unsaved && !saves_then_closes {
            self.open_overlay(Overlay::QuitUnsaved, window, cx);
        }
        let close_now = !asks_unsaved
            && (self.quit_confirmed
                || match quit_step(read_on_quit(), self.n_terminals()) {
                    QuitStep::Close | QuitStep::Keep => {
                        self.persist();
                        true
                    }
                    QuitStep::StopAll => {
                        self.stop_all();
                        true
                    }
                    QuitStep::Prompt => {
                        self.open_overlay(Overlay::Quit, window, cx);
                        false
                    }
                });
        if close_now {
            self.save_window_placement(window);
            self.quit_confirmed = true;
            // 분리 창이 하나라도 남으면 앱이 끝나지 않는다. 탭은 이미 저장했고 다음 시작에는 첫 칸 끝에 놓인다.
            self.close_detached_windows(cx);
        }
        close_now
    }

    /// 앱 종료 요청(macOS의 Cmd+Q·메뉴 Quit): 창 닫기 버튼과 같은 흐름(저장 안 한 파일·종료 묻기)을 타고, 닫아도 되면 창을 닫는다.
    /// 묻기 창이 떠야 하면 창은 그대로 두고 사용자의 선택을 기다린다.
    #[cfg(target_os = "macos")]
    pub(crate) fn request_quit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.on_close_requested(window, cx) {
            window.remove_window();
        } else {
            // 묻기 창은 본 창에 뜨므로, 분리 창이나 다른 앱에서 눌렀어도 본 창을 앞으로 가져와 보이게 한다.
            self.activate_main(window);
        }
    }

    /// 열려 있는 메뉴·목록·패널·묻기 창이 키를 받는 중이라 배율 키가 듣지 않는 상태인지. `on_capture_key`에서 앱 단축키에 닿기 전에 갈라지는 조건들이다.
    fn holds_zoom_keys(&self) -> bool {
        self.menu.is_some() || self.usage_popup.is_some() || self.quick.open || self.overlay != Overlay::None
    }

    /// 창 전체가 받는 키: 앱 단축키(탭 이동·분할·새 터미널·닫기·사이드바 접기)와 묻기 창의 Enter·Esc. 터미널보다 먼저 받는다.
    fn on_capture_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        // 비라틴 배열의 글자 키는 같은 자리의 영문 이름으로 바꿔 단축키를 맞춘다.
        let key_name = crate::platform_keys::shortcut_key(&keystroke.key);
        let key = key_name.as_str();
        if key == "escape" && (self.tab_drag.is_some() || self.file_drag.is_some()) {
            // 탭을 끌던 중의 Esc: 끌기를 취소한다(놓아도 아무 일 없다).
            self.cancel_tab_drag(window, cx);
            cx.stop_propagation();
        } else if self.menu.is_some() {
            self.menu_key(key, window, cx);
            cx.stop_propagation();
        } else if self.usage_popup.is_some() {
            // 사용량 목록: Esc는 닫고, 검색칸이 있으면 나머지 키는 입력칸이 받는다. 검색칸이 없으면 키가 터미널로 가지 않는다.
            let search_shown = search_visible(self.usage.book.profiles().len(), &self.usage_popup_query(cx));
            if key == "escape" {
                self.close_usage_popup(window, cx);
                cx.stop_propagation();
            } else if !search_shown {
                cx.stop_propagation();
            }
        } else if self.quick.open {
            // 빠른 설정이 열려 있는 동안 키는 터미널로 가지 않는다. Esc는 펼친 선택지를 먼저 접고, 그다음 패널을 닫는다.
            if self.quick.recording.is_some() {
                self.record_shortcut(&key_input(keystroke, key), cx);
            } else if key == "escape" {
                if self.quick.expanded.is_some() {
                    self.quick.expanded = None;
                    cx.notify();
                } else {
                    self.close_quick_settings(window, cx);
                }
            }
            cx.stop_propagation();
        } else if self.overlay == Overlay::Accounts {
            // Accounts 창은 입력칸이 키를 받는다. 여기서는 Esc만 다룬다: 열린 수정이나 추가 양식(계정이 이미 있을 때)이 있으면 그것을, 없으면 창을 닫는다.
            if key == "escape" {
                let editing = self
                    .accounts
                    .model
                    .as_ref()
                    .is_some_and(|model| model.editing != crate::accounts::model::Editing::None);
                let cancelling_add =
                    self.accounts.model.as_ref().is_some_and(|model| model.form_visible && !model.profiles.is_empty());
                if editing {
                    self.accounts_cancel_edit(window, cx);
                } else if cancelling_add {
                    self.accounts_cancel_form(window, cx);
                } else {
                    self.cancel_overlay(window, cx);
                }
                cx.stop_propagation();
            }
        } else if self.overlay == Overlay::UseAnotherAi {
            // Use another AI 창: 보낼 곳 목록이 열려 있으면 ↑·↓·Home·End·Enter·Esc는 목록이 받고, 닫혀 있으면 Esc만 창을 닫는다.
            // 나머지 키와 Enter(줄바꿈)는 글 칸이 받는다.
            if self.another_ai_key(key, modifiers.secondary(), window, cx) {
                cx.stop_propagation();
            }
        } else if self.overlay == Overlay::QuickOpen {
            // 빠른 열기: ↑·↓·Home·End는 목록 강조, Esc는 닫기, Enter는 입력칸이 알리는 사건으로 받는다. 나머지 키는 입력칸이 받는다.
            if let Some(nav) =
                paddock_core::menu_nav::NavKey::from_name(key).filter(|nav| matches!(nav, NavKey::Up | NavKey::Down))
            {
                self.quick_open_step(nav, cx);
                cx.stop_propagation();
            } else if key == "escape" {
                self.cancel_overlay(window, cx);
                cx.stop_propagation();
            }
        } else if matches!(
            self.overlay,
            Overlay::Rename(_) | Overlay::NewEntry { .. } | Overlay::GoToLine { .. } | Overlay::ReviewNote { .. }
        ) {
            // 이름 바꾸기·새 항목 창의 Enter는 입력칸이 한글 조합을 확정한 뒤 알리는 사건으로 받는다. 여기서는 Esc만 다루고
            // 나머지 키는 입력칸이 받도록 흘려보낸다.
            if key == "escape" {
                self.cancel_overlay(window, cx);
                cx.stop_propagation();
            }
        } else if self.overlay != Overlay::None {
            match key {
                "enter" => self.confirm_overlay(window, cx),
                "escape" => self.cancel_overlay(window, cx),
                _ => {}
            }
            cx.stop_propagation();
        } else if key == "escape" && self.find_input_focused(window, cx) {
            // 찾기 입력칸에서 Esc: 띠를 닫고 키 입력을 선택한 터미널로 돌린다.
            self.close_terminal_find(window, cx);
            cx.stop_propagation();
        } else if key == "escape" && self.search.open && self.search_input_focused(window, cx) {
            // 검색 입력칸에서 Esc: 검색 보기를 닫고 키 입력을 선택한 탭으로 돌린다.
            self.close_search(window, cx);
            cx.stop_propagation();
        } else if ShortcutScheme::NATIVE.accepts_command_key(modifiers.platform) {
            let scheme = ShortcutScheme::NATIVE;
            let input = KeyInput {
                key,
                key_char: keystroke.key_char.as_deref(),
                control: modifiers.control,
                shift: modifiers.shift,
                alt: modifiers.alt,
                command: modifiers.platform,
            };
            // 목록이 키를 받는 동안의 F2(이름 바꾸기)·Ctrl+V(붙여넣기, macOS는 Cmd+V). 아니면 이 키들은 터미널로 가고, 다른 키는 목록이 키를 거두게 한다.
            let list_modifiers = (scheme.primary(&input), modifiers.shift, modifiers.alt);
            if self.waiting_flow.chord.matches(&input) {
                // 누르고 있어 되풀이되는 입력은 삼키기만 한다.
                if !event.is_held {
                    self.go_to_waiting(self.main_spot(), window, cx);
                }
                cx.stop_propagation();
            } else if self.list_key_pressed(key, list_modifiers, window, cx)
                || self.tab_bar_key_pressed(key, modifiers.control || modifiers.platform, modifiers.alt, window, cx)
                || self.run_file_shortcut(file_shortcut(&input, scheme), window, cx)
                // PDF 탭이 활성이면 Cmd·Ctrl + `=`·`-`·`0`은 터미널 글꼴 크기 키보다 먼저 PDF 배율로 간다.
                || self.run_preview_shortcut(preview_shortcut(&input, scheme), window, cx)
            {
                cx.stop_propagation();
            } else if let Some(shortcut) = app_shortcut(&input, scheme) {
                self.run_shortcut(shortcut, window, cx);
                cx.stop_propagation();
            }
        }
    }

    /// 앱 단축키 하나를 실행한다. 터미널보다 먼저 받으므로 이 키들은 PTY로 가지 않는다.
    pub(crate) fn run_shortcut(
        &mut self,
        shortcut: AppShortcut,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match shortcut {
            AppShortcut::PreviousTab => self.step_tab(TabTarget::Previous, window, cx),
            AppShortcut::NextTab => self.step_tab(TabTarget::Next, window, cx),
            AppShortcut::FirstTab => self.step_tab(TabTarget::First, window, cx),
            AppShortcut::LastTab => self.step_tab(TabTarget::Last, window, cx),
            AppShortcut::TabAt(index) => self.step_tab(TabTarget::Index(index), window, cx),
            AppShortcut::ZoomIn => self.quick_step(Row::Zoom, 1, window, cx),
            AppShortcut::ZoomOut => self.quick_step(Row::Zoom, -1, window, cx),
            AppShortcut::NewTerminalHere => self.new_terminal_here(window, cx),
            AppShortcut::SplitRight => self.split_selected(Orientation::Horizontal, window, cx),
            AppShortcut::SplitDown => self.split_selected(Orientation::Vertical, window, cx),
            AppShortcut::ToggleSidebar => self.toggle_sidebar(window, cx),
            AppShortcut::CloseActiveTab => self.close_active_tab(window, cx),
            AppShortcut::SearchInFolder => self.toggle_search(window, cx),
            AppShortcut::FindInTerminal => self.open_terminal_find(window, cx),
            AppShortcut::QuickOpen => self.toggle_quick_open(window, cx),
        }
    }

    /// 상태 줄 묶음. book이 바뀌지 않고 같은 분 안이면 앞서 계산한 것을 다시 쓴다(경과 시간·초기화까지 남은 시간이 분 단위라서다).
    fn usage_bar_groups(&self) -> Rc<Vec<paddock_core::usage_scopes::GroupView>> {
        let now = chrono::Utc::now().timestamp();
        let items = self.usage.items;
        let key: BarKey = (self.usage.book.n_changes(), now / 60, items.claude, items.codex, items.agy);
        let cached = self
            .bar_cache
            .borrow()
            .as_ref()
            .filter(|(cached_key, _)| *cached_key == key)
            .map(|(_, groups)| groups.clone());
        cached.unwrap_or_else(|| {
            let groups = Rc::new(bar_groups(&self.usage.book, &|provider| items.provider(provider), now));
            *self.bar_cache.borrow_mut() = Some((key, groups.clone()));
            groups
        })
    }

    fn render_notice(
        &self,
        notice: &Notice,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let (headline, detail) = match notice {
            Notice::ProtocolMismatch { daemon_version } => protocol_mismatch_text(*daemon_version),
            Notice::DaemonStalled => (
                "The terminal daemon is not responding".to_string(),
                "Restarting it ends the terminals it holds. Quit leaves it running untouched.".to_string(),
            ),
            Notice::Failed(message) => ("Could not open a terminal".to_string(), message.clone()),
        };
        let palette = colors();
        let mut buttons = div().flex().flex_row().gap(zpx(dialog_size::BUTTON_GAP));
        match notice {
            Notice::ProtocolMismatch { .. } => {
                buttons = buttons.child(button("Replace", ButtonKind::Primary).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                        this.connect(Connect::Open(Policy::Replace), window, cx)
                    }),
                ));
            }
            Notice::DaemonStalled => {
                buttons = buttons.child(button("Restart daemon", ButtonKind::Primary).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                        this.connect(Connect::RestartStalled, window, cx)
                    }),
                ));
            }
            Notice::Failed(_) => {
                buttons = buttons.child(button("Retry", ButtonKind::Primary).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                        this.connect(Connect::Open(Policy::ReplaceIfIdle), window, cx)
                    }),
                ));
            }
        }
        buttons = buttons.child(
            button("Quit", ButtonKind::Secondary)
                .on_mouse_down(MouseButton::Left, cx.listener(|_this, _event: &MouseDownEvent, _window, cx| cx.quit())),
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(zpx(dialog_size::CONTENT_PADDING))
            .child(div().text_size(zpx(text::DIALOG_TITLE)).text_color(hsla(palette.warning)).child(headline))
            .child(div().child(detail))
            .child(buttons)
    }

    /// 사이드바·탭 줄·본문·상태 줄을 담은 창 본체.
    fn render_workspace(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let palette = colors();
        let collapsed = self.workspace.sidebar_collapsed();
        let viewport = window.viewport_size();
        // 탭 줄과 칸 위치는 본문이 실제로 차지한 크기를 쓴다. 처음 그릴 때는 창 크기에서 사이드바를 뺀 값으로 어림한다.
        let measured = self.body_size.get();
        let sidebar_width =
            if collapsed { 0.0 } else { crate::look::scaled(self.sidebar_width + sidebar::SPLIT_WIDTH) };
        let estimate_height = f32::from(viewport.height)
            - crate::look::scaled(paddock_core::theme::titlebar::HEIGHT + tab::BAR_HEIGHT + status_bar::HEIGHT);
        let viewport_now = (f32::from(viewport.width), f32::from(viewport.height));
        // 파일 칸이 있으면 본문 폭을 터미널 배치와 파일 칸이 나눠 쓴다.
        let file_pane_now = self.workspace.file_pane().cloned();
        let full_width = f32::from(viewport.width) - sidebar_width;
        let (terminal_width, file_width) = match &file_pane_now {
            Some(pane) => split_body_width(full_width, pane.ratio, crate::look::scaled(split::MIN_PANE_SIZE)),
            None => (full_width, 0.0),
        };
        self.file_body_width.set(full_width);
        let estimate = (terminal_width, estimate_height.max(0.0));
        let (width, height) =
            strip_body_size(measured, self.rendered_viewport.replace(viewport_now), viewport_now, estimate);
        let geometry = StripGeometry { width, height, file_width };
        self.body_size_used.set(self.body_size.get());
        self.right_buttons_width_used.set(self.right_buttons_width.get());
        let layout = self.workspace.view_layout();
        let terminal_area = match &layout {
            Some(layout) => pane_area(self, layout, geometry, self.body_size.clone(), cx),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(hsla(palette.fg_muted))
                .child("No terminal open. Click + in the Work list to open one."),
        };
        let body = match &file_pane_now {
            Some(pane) => {
                div().size_full().flex().flex_row().child(div().flex_1().min_w_0().h_full().child(terminal_area)).child(
                    div()
                        .relative()
                        .flex_none()
                        .w(px(file_width))
                        .h_full()
                        .child(file_pane(self, pane, cx))
                        .child(file_divider(self, cx)),
                )
            }
            None => terminal_area,
        };
        let main = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(tab_bar(self, geometry, layout.as_ref(), cx))
            .child(div().flex_1().min_h_0().child(body))
            // 사이드바 경계선의 잡는 영역은 본문 왼쪽 가장자리에 겹쳐 놓는다(보이는 선은 아래 줄에 따로 있다).
            .children((!collapsed).then(|| self.sidebar_divider(cx)));
        // 알릴 문제가 없으면 선택한 터미널이 쓰는 계정(없으면 `Local shell`)을 보인다.
        let git_problem = match self.git.repo() {
            Repo::Unavailable(message) => Some(message.clone()),
            _ => None,
        };
        let status_problem = if self.breakaway_denied {
            Some("Terminals will stop when Paddock closes".to_string())
        } else {
            self.status.clone()
        };
        // 왼쪽 메시지의 우선순위는 오류·경고(`status`) → 복사 안내 → git 문제다. 복사 안내는 문제가 아니라 경고 색을 쓰지 않는다.
        let (message, is_problem) = match (status_problem, self.copy_notice.as_ref(), git_problem) {
            (Some(problem), _, _) => (Some(problem), true),
            (None, Some((_, notice)), _) => (Some(notice.clone()), false),
            (None, None, Some(problem)) => (Some(problem), true),
            (None, None, None) => (None, false),
        };
        let status_text = message.or_else(|| {
            let tab = self.workspace.selected().and_then(|id| self.workspace.tab(id))?;
            let state = tab.content.session.grid.shared.state.lock().ok().and_then(|state| state.clone());
            Some(crate::agent_view::status_scope_text(state.as_ref()))
        });
        // 오른쪽 묶음의 순서는 사용량 → 검토 메모 수 → 저장 표시다. 검토 메모 수와 저장 표시가 먼저 자리를 쥐고,
        // 사용량 묶음이 남은 폭에 안 들어가면 `Usage` 단추 하나로 접힌다.
        let status_text = status_text.map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "));
        let remote_status = self.remote.model.status_bar_label();
        let usage_groups = self.usage_bar_groups();
        let review_label = self.review_notes_label();
        let memory_shown = self.usage.items.memory;
        let remote_width = remote_status
            .as_ref()
            .map_or(0.0, |(label, _)| label.chars().count() as f32 * 7.5 + 32.0);
        let other_right = crate::usage::bar::other_right_width(review_label.as_deref(), self.save_status())
            + if memory_shown { crate::usage::bar::memory_group_width() } else { 0.0 }
            + remote_width;
        let usage_mode = bar_mode(
            f32::from(viewport.width) / crate::look::zoom(),
            status_text.as_ref().map_or(0, |text| text.chars().count()),
            other_right,
            &usage_groups,
            status_bar::PADDING_X,
        );
        self.usage_mode.set(usage_mode);
        let status_tip = status_text.clone();
        let mut left_status = div()
            .id("status-left-text")
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .truncate()
            .children(status_text);
        if let Some(tip) = status_tip {
            left_status = left_status.tooltip(crate::usage::bar::tooltip(tip));
        }
        let status = div()
            .flex_none()
            .h(zpx(status_bar::HEIGHT))
            .px(zpx(status_bar::PADDING_X))
            .flex()
            .items_center()
            .border_t_1()
            .border_color(hsla(palette.status_bar_border))
            .bg(hsla(palette.status_bar_bg))
            .text_size(zpx(text::SMALL))
            .text_color(hsla(if is_problem { palette.warning } else { palette.status_bar_fg }))
            .justify_between()
            .child(left_status)
            .child(
                div()
                    .flex_none()
                    .h_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(paddock_core::theme::usage_group::GROUP_GAP))
                    .text_color(hsla(palette.status_bar_fg))
                    .children(remote_status.map(|(label, ready)| {
                        let dot_color = if ready { palette.terminal_ansi[10] } else { palette.warning };
                        div()
                            .id("status-remote")
                            .h_full()
                            .px(zpx(paddock_core::theme::status_bar::REMOTE_PADDING_X))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(paddock_core::theme::status_bar::REMOTE_GAP))
                            .cursor_pointer()
                            .hover(|style| style.bg(gpui_kit::rgba(colors().status_hover_bg)))
                            .tooltip(crate::usage::bar::tooltip("Open Remote access".to_string()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.open_remote(window, cx);
                                }),
                            )
                            .child(
                                div()
                                    .w(zpx(paddock_core::theme::status_bar::REMOTE_DOT_SIZE))
                                    .h(zpx(paddock_core::theme::status_bar::REMOTE_DOT_SIZE))
                                    .rounded(zpx(paddock_core::theme::status_bar::REMOTE_DOT_RADIUS))
                                    .bg(hsla(dot_color)),
                            )
                            .child(label)
                    }))
                    .children(crate::usage::bar::usage_elements(self, &usage_groups, usage_mode, cx))
                    .children(memory_shown.then(|| crate::usage::bar::memory_group(self.memory.gauge.as_ref())))
                    .children(review_label)
                    .children(crate::files::editing_view::save_status_view(self, cx)),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .children((!collapsed).then(|| work_list(self, cx)))
                    .children(
                        (!collapsed).then(|| {
                            div().flex_none().w(zpx(sidebar::SPLIT_WIDTH)).h_full().bg(hsla(palette.split_line))
                        }),
                    )
                    .child(main),
            )
            .child(status)
    }
}

impl Focusable for WorkWindow {
    fn focus_handle(
        &self,
        _cx: &gpui_kit::App,
    ) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for WorkWindow {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        #[cfg(feature = "automation")]
        crate::automation::count_draw();
        let palette = colors();
        // 행 끌기가 끝났으면(행 밖에서 놓은 경우 포함) 놓을 자리 표식을 비운다.
        if self.row_drop.is_some() && !cx.has_active_drag() {
            self.row_drop = None;
        }
        // 탭 끌기도 같다: 끌기가 끝났으면 끌기 상태와 놓을 자리 미리보기를 비운다.
        self.settle_tab_drag(cx);
        // 닫힌 이미지·PDF 쪽의 그래픽 메모리를 돌려준다.
        let buried = self.graveyard.drain();
        let has_buried = !buried.is_empty();
        for image in buried {
            let _ = window.drop_image(image);
        }
        // 그래픽 드라이버가 텍스처를 한 프레임 뒤에 풀기도 하므로, 반납한 뒤 한 번 더 그려 놀 때도 풀리게 한다.
        // 그리는 도중의 `refresh`는 무시되므로, 다음 프레임이 시작될 때 다시 그리도록 맡긴다.
        if has_buried {
            // 분리된 파일 창도 자기 텍스처 보관소의 몫을 비우도록 같이 다시 그리게 한다(`ImageMirror`).
            let file_windows: Vec<AnyWindowHandle> =
                self.detached_file_windows.values().map(|handle| handle.window).collect();
            window.on_next_frame(move |window, cx| {
                window.refresh();
                for handle in file_windows {
                    let _ = handle.update(cx, |_, file_window, _| file_window.refresh());
                }
            });
        }
        let content = match &self.phase {
            Phase::Connecting(message) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(hsla(palette.fg_muted))
                .child(*message),
            Phase::Ready => {
                let workspace = self.render_workspace(window, cx);
                if self.reveal_selected.replace(false) {
                    self.reveal_until.set(Some(Instant::now() + REVEAL_SETTLE));
                }
                workspace
            }
            Phase::Notice(notice) => self.render_notice(notice, cx),
        };
        let mut root = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(hsla(palette.app_bg))
            .text_color(hsla(palette.fg))
            .font_family(ui_family())
            .text_size(zpx(text::UI))
            .track_focus(&self.focus)
            .key_context("WorkWindow")
            .on_action(
                cx.listener(|this, _: &StepPreviousTab, window, cx| this.step_tab(TabTarget::Previous, window, cx)),
            )
            .on_action(cx.listener(|this, _: &StepNextTab, window, cx| this.step_tab(TabTarget::Next, window, cx)))
            .on_action(cx.listener(|this, _: &SearchInFolderFromEditor, window, cx| this.toggle_search(window, cx)))
            .capture_key_down(cx.listener(Self::on_capture_key))
            .capture_any_mouse_down(
                cx.listener(|this, _event: &MouseDownEvent, window, cx| this.reset_tab_drag(window, cx)),
            )
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DragTab>, window, cx| this.tab_drag_moved(event, window, cx)),
            )
            .on_drop(cx.listener(|this, dropped: &DragTab, window, cx| this.tab_dropped(dropped, window, cx)))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DragFileTab>, _window, cx| this.file_drag_moved(event, cx)),
            )
            .on_drop(cx.listener(|this, _dropped: &DragFileTab, _window, cx| this.file_dropped(cx)))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    this.tab_released_outside(event.position, window, cx)
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.drag_divider(event, cx);
                this.drag_sidebar(event, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, window, cx| {
                    this.end_divider_drag(cx);
                    this.end_sidebar_drag(window, cx);
                }),
            )
            // 첫 자식이어야 다른 요소의 휠 처리기보다 먼저 받는다.
            .child(wheel_zoom_catcher(cx.entity().downgrade()))
            .children(titlebar_view(window, "Paddock"))
            .child(div().flex_1().min_h_0().child(content))
            .children(self.tab_drag_overlay());
        root = self.render_overlay(root, window, cx);
        if let Some(menu) = self.menu.clone() {
            root = root.child(menu_panel(self, &menu, cx));
        }
        if let Some(popup) = crate::usage::popup::usage_popup_view(
            self,
            (f32::from(window.viewport_size().width), f32::from(window.viewport_size().height)),
            cx,
        ) {
            root = root.child(popup);
        }
        if let Some(notice) = self.memory.notice.as_ref() {
            root = root.child(crate::usage::bar::memory_notice_view(notice, cx));
        }
        if self.quick.open {
            let viewport = window.viewport_size();
            root = root.child(quick_panel(self, (f32::from(viewport.width), f32::from(viewport.height)), cx));
        }
        root
    }
}

impl WheelZoomTarget for WorkWindow {
    fn wheel_zoom(&mut self) -> &mut WheelZoom {
        &mut self.wheel_zoom
    }

    fn zoom_by_wheel(
        &mut self,
        step: ZoomStep,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (preview, shortcut) = zoom_shortcuts(step);
        // 배율 키와 같은 차례: PDF 탭이 활성이면 PDF 배율, 아니면 창 전체 배율.
        if !self.holds_zoom_keys() && !self.run_preview_shortcut(Some(preview), window, cx) {
            self.run_shortcut(shortcut, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_c7_protocol_mismatch_notice_names_both_versions_and_warns_of_a_forced_stop_only_for_a_rejecting_daemon() {
        let (headline, detail) = protocol_mismatch_text(Some(1));
        assert_eq!(
            headline,
            format!("The running terminal daemon speaks protocol v1; this Paddock needs v{PROTOCOL_VERSION}")
        );
        assert_eq!(detail, "Replacing it ends the terminals it holds. Quit leaves it running untouched.");
        // 인사를 거절한 옛 데몬은 종료 요청을 받지 못해 강제로 끝내므로 기록 손실을 알린다.
        let (headline_forced, detail_forced) = protocol_mismatch_text(None);
        assert_eq!(headline_forced, headline);
        assert!(detail_forced.contains("forced stop"), "{detail_forced}");
        assert!(detail_forced.contains("history may be lost"), "{detail_forced}");
        assert_eq!(
            detail_forced,
            "Replacing it ends the terminals it holds (forced stop — the last few seconds of terminal history may be lost). Quit leaves it running untouched."
        );
    }
}
