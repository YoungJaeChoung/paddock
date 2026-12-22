//! Paddock 네이티브 앱 실행 진입점: 창을 먼저 열고, 데몬 연결과 터미널 되살리기는 창 안에서 한다.
#![cfg_attr(windows, windows_subsystem = "windows")]

use gpui_kit::{
    App, AppContext, TitlebarOptions, WindowBounds, WindowOptions, application, init, open_window, px, size,
};
use paddock_app::window_view::WorkWindow;
use paddock_app::{app_log, fatal_report, single_instance, state_store};
use paddock_core::window_placement::{self, Rect, WindowPlacement};

/// 처음 여는 창의 크기(논리 px).
mod window_size {
    pub const WIDTH: f32 = 1380.0;
    pub const HEIGHT: f32 = 880.0;
    /// 사용자가 창을 줄일 수 있는 최소 크기.
    pub const MIN_WIDTH: f32 = 1000.0;
    pub const MIN_HEIGHT: f32 = 650.0;
    /// `--offscreen` 창의 크기. 자동 점검 대본의 화면 기준이 되므로 기본 크기가 바뀌어도 그대로 둔다.
    #[cfg(feature = "automation")]
    pub const OFFSCREEN_WIDTH: f32 = 1000.0;
    #[cfg(feature = "automation")]
    pub const OFFSCREEN_HEIGHT: f32 = 640.0;
    /// `--offscreen` 창이 대본의 `resize`로 커져도 화면에 걸치지 않도록 왼쪽으로 비켜 두는 폭.
    #[cfg(feature = "automation")]
    pub const OFFSCREEN_RESERVED_WIDTH: f32 = 4000.0;
    /// `--offscreen`일 때 창의 위쪽 y 좌표.
    #[cfg(feature = "automation")]
    pub const OFFSCREEN_Y: f32 = 100.0;
}

const WINDOW_TITLE: &str = "Paddock";

fn main() {
    // Finder·Dock으로 연 macOS 앱은 launchd의 기본 PATH를 받는다. 다른 스레드가 생기기 전에 로그인 셸의 PATH로 바꾼다.
    #[cfg(target_os = "macos")]
    paddock_app::login_environment::adopt_login_shell_path();
    // 그 기본 환경에는 로케일도 없어 터미널의 `pbcopy`가 한글이 섞인 글을 빈 내용으로 복사한다. 마찬가지로 다른 스레드가 생기기 전에 정한다.
    #[cfg(target_os = "macos")]
    paddock_app::login_environment::ensure_utf8_ctype();
    // 자동 점검의 화면 밖 실행은 사용자 화면에 오류 창을 띄우지 않는다.
    let quiet = cfg!(feature = "automation") && std::env::args().any(|arg| arg == "--offscreen");
    fatal_report::install(!quiet);
    // 같은 사용자 폴더에서 이미 앱이 떠 있으면 그 창을 앞으로 가져오고 끝낸다. 자동 점검 실행은 사용자의 창을 건드리지 않도록 확인하지 않는다.
    let automation_run =
        cfg!(feature = "automation") && std::env::args().any(|arg| arg == "--offscreen" || arg == "--script");
    // 기존 앱의 창을 앞으로 가져왔으면(Handed) 아무것도 열지 않고 끝낸다.
    if let single_instance::Entry::Open(instance) = single_instance::enter(automation_run) {
        run_app(instance);
    }
}

/// 앱을 띄워 창이 모두 닫힐 때까지 돌린다. `instance`(중복 실행 잠금)는 앱이 끝날 때까지 쥔다.
fn run_app(instance: single_instance::Guard) {
    let records_main_window = instance.holds_lock();
    app_log::event("app started");
    application().with_assets(paddock_app::icons::AppAssets).run(move |cx| {
        init(cx);
        paddock_app::window_view::bind_keys(cx);
        #[cfg(target_os = "macos")]
        paddock_app::app_menu::install(cx);
        paddock_app::chrome::sync_component_theme(cx);
        cx.on_window_closed(|cx, _window_id| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        open_main_window(cx, records_main_window);
    });
    // 앱이 끝날 때 돌고 있던 사용량 조회의 자식 프로세스를 남기지 않는다.
    paddock_app::usage::child::terminate_all();
    drop(instance);
}

fn window_options(cx: &App) -> WindowOptions {
    // 화면 배율(설정의 확대 단계)이 크면 사이드바·탭 줄 같은 고정 요소도 같이 커지므로 처음 창 크기도 같은 배율로 키운다.
    // 화면(주 모니터)의 90%를 넘지는 않는다.
    let zoom = paddock_app::look::zoom();
    let limit = |wanted: f32, available: Option<f32>| available.map_or(wanted, |available| wanted.min(available * 0.9));
    let display = cx.primary_display().map(|display| display.bounds().size);
    let width = limit(window_size::WIDTH * zoom, display.map(|size| f32::from(size.width)));
    let height = limit(window_size::HEIGHT * zoom, display.map(|size| f32::from(size.height)));
    // 지난번에 저장한 위치·크기가 있으면 그것으로 연다(없으면 가운데에 기본 크기로 연다).
    let (bounds, display_id) = match state_store::load_window() {
        Some(saved) => restored_bounds(&saved, cx),
        None => (WindowBounds::centered(size(px(width), px(height)), cx), None),
    };
    // 최소 크기는 창이 열릴 화면 기준으로 계산한다(저장한 화면이 없으면 주 화면). 같은 배율을 따르고,
    // 작은 화면에서는 화면의 90%를 넘지 않는다(넘으면 창을 화면에 맞출 수 없다).
    let opening_display = display_id.and_then(|id| cx.find_display(id)).or_else(|| cx.primary_display());
    let opening_size = opening_display.map(|display| display.bounds().size);
    let min_width = limit(window_size::MIN_WIDTH * zoom, opening_size.map(|size| f32::from(size.width)));
    let min_height = limit(window_size::MIN_HEIGHT * zoom, opening_size.map(|size| f32::from(size.height)));
    // 옛 버전이 저장한 창은 지금의 최소 크기보다 작을 수 있어, 작으면 최소 크기까지 키운다(위치는 그대로).
    let raised = |bounds: gpui_kit::Bounds<gpui_kit::Pixels>| {
        gpui_kit::Bounds::new(
            bounds.origin,
            size(px(f32::from(bounds.size.width).max(min_width)), px(f32::from(bounds.size.height).max(min_height))),
        )
    };
    let bounds = match bounds {
        WindowBounds::Windowed(rect) => WindowBounds::Windowed(raised(rect)),
        WindowBounds::Maximized(rect) => WindowBounds::Maximized(raised(rect)),
        other => other,
    };
    // Windows는 제목줄을 앱이 직접 그린다(`titlebar`). 다른 OS는 시스템 제목줄을 그대로 쓴다.
    WindowOptions {
        window_bounds: Some(bounds),
        window_min_size: Some(size(px(min_width), px(min_height))),
        // 보조 화면에 있던 창은 그 화면에서 열어야 화면 배율이 맞고, Windows가 창을 주 화면으로 옮기지 않는다.
        display_id,
        titlebar: Some(TitlebarOptions {
            title: Some(WINDOW_TITLE.into()),
            appears_transparent: cfg!(windows),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// 저장한 창 상태를 열 창 모양으로 바꾼다. 저장한 자리가 연결된 화면 밖이면 크기만 지키고 주 화면 가운데에 연다.
/// 최대화였으면 최대화를 풀었을 때의 사각형을 함께 넘겨, 사용자가 최대화를 풀면 저장한 크기로 돌아가게 한다.
fn restored_bounds(
    saved: &WindowPlacement,
    cx: &App,
) -> (WindowBounds, Option<gpui_kit::DisplayId>) {
    let rect_of = |display: &dyn gpui_kit::PlatformDisplay| {
        let bounds = display.bounds();
        Rect {
            left: f32::from(bounds.origin.x),
            top: f32::from(bounds.origin.y),
            width: f32::from(bounds.size.width),
            height: f32::from(bounds.size.height),
        }
    };
    // 판단 규칙은 주 화면이 목록 맨 앞에 있어야 한다.
    let primary = cx.primary_display();
    let primary_id = primary.as_ref().map(|display| display.id());
    let ordered: Vec<_> = primary
        .iter()
        .cloned()
        .chain(cx.displays().into_iter().filter(|display| Some(display.id()) != primary_id))
        .collect();
    let displays: Vec<Rect> = ordered.iter().map(|display| rect_of(display.as_ref())).collect();
    let restore = window_placement::resolve(saved, &displays);
    let window_size = size(px(restore.size.0), px(restore.size.1));
    let bounds = match restore.origin {
        Some((x, y)) => gpui_kit::Bounds::new(gpui_kit::point(px(x), px(y)), window_size),
        None => gpui_kit::Bounds::centered(None, window_size, cx),
    };
    let display_id = restore.display.and_then(|index| ordered.get(index)).map(|display| display.id());
    let bounds = if restore.maximized { WindowBounds::Maximized(bounds) } else { WindowBounds::Windowed(bounds) };
    (bounds, display_id)
}

/// 앱 창을 연다. 창을 닫으면 앱이 끝나지만 데몬과 터미널은 남는다(종료 묻기에서 끝내기를 고르지 않는 한).
/// `records_main_window`이면(중복 실행 잠금을 쥔 앱) 주 창의 핸들을 적어 다음 실행이 이 창을 앞으로 가져오게 한다.
fn open_main_window(
    cx: &mut App,
    records_main_window: bool,
) {
    #[cfg(feature = "automation")]
    let args = AutomationArgs::from_command_line();
    #[cfg_attr(not(feature = "automation"), allow(unused_mut))]
    let mut options = window_options(cx);
    // 자동 점검은 사용자의 화면과 포커스를 가리지 않도록 화면 밖에 활성화 없이 띄울 수 있다.
    #[cfg(feature = "automation")]
    if args.offscreen {
        options.focus = false;
        // 대본의 `resize`가 최소 크기보다 작은 창도 쓴다.
        options.window_min_size = None;
        options.window_bounds = Some(WindowBounds::Windowed(gpui_kit::Bounds::new(
            gpui_kit::point(
                px(paddock_app::automation::offscreen_x(window_size::OFFSCREEN_RESERVED_WIDTH)),
                px(window_size::OFFSCREEN_Y),
            ),
            size(px(window_size::OFFSCREEN_WIDTH), px(window_size::OFFSCREEN_HEIGHT)),
        )));
    }
    // 터미널·파일 관리자에서 실행한 macOS 앱은 활성 앱이 되지 못해 창이 다른 앱 창 뒤에 생긴다. 시작 때 앱을 활성화한다.
    // 화면 밖 자동 점검은 사용자의 포커스를 가리지 않도록 활성화하지 않는다.
    #[cfg(feature = "automation")]
    let should_activate = !args.offscreen;
    #[cfg(not(feature = "automation"))]
    let should_activate = true;
    #[cfg(feature = "automation")]
    let hooks = args.script.and_then(|path| {
        let daemon_exe = paddock_app::daemon_launch::sibling_daemon_exe().ok()?;
        let hooks = paddock_app::automation::Hooks::new(daemon_exe);
        paddock_app::automation::run(path, hooks.clone());
        Some(hooks)
    });
    let (window_handle, view) = open_window(options, cx, move |window, cx| {
        if records_main_window && let Some(hwnd) = paddock_app::platform_keys::window_hwnd(window) {
            single_instance::record_main_window(hwnd);
        }
        let view = cx.new(|cx| WorkWindow::new(window, cx));
        #[cfg(feature = "automation")]
        if let Some(hooks) = hooks {
            view.update(cx, |view, cx| view.start_automation(hooks, window, cx));
        }
        view
    })
    .expect("Failed to open window");
    #[cfg(target_os = "macos")]
    paddock_app::app_menu::register_main_window(window_handle, view.downgrade(), cx);
    #[cfg(not(target_os = "macos"))]
    let _ = (window_handle, view);
    if should_activate {
        cx.activate(true);
    }
}

/// 자동 점검 대본을 켜는 실행 인자. `automation` 기능으로 빌드한 개발용 실행 파일만 읽는다.
#[cfg(feature = "automation")]
struct AutomationArgs {
    script: Option<std::path::PathBuf>,
    /// 창을 화면 밖에 활성화 없이 띄운다(`--offscreen`).
    offscreen: bool,
}

#[cfg(feature = "automation")]
impl AutomationArgs {
    /// `--script 파일`과 `--out 폴더`를 읽는다. 결과 폴더가 없으면 임시 폴더 아래에 만든다.
    fn from_command_line() -> Self {
        let args: Vec<String> = std::env::args().collect();
        let value = |key: &str| args.iter().position(|arg| arg == key).and_then(|i| args.get(i + 1)).cloned();
        let out = value("--out")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("paddock-app-out"));
        paddock_app::automation::init(out);
        let offscreen = args.iter().any(|arg| arg == "--offscreen");
        paddock_app::automation::set_offscreen(offscreen);
        Self { script: value("--script").map(std::path::PathBuf::from), offscreen }
    }
}
