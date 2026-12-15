//! 브라우저 WebSocket ↔ `paddock-daemon` 터미널 중계.
//!
//! - 목록: 연결 직후와 2초마다 `LIST`를 읽어 바뀐 것만 브라우저에 보낸다(입력 필요 → 작업 중 → 나머지 정렬). 목록용 데몬 연결은 하나를 계속 쓴다.
//! - 구경: 브라우저가 터미널을 고르면 별도 데몬 연결에 `WATCH`를 보내 주 연결(PC 앱)을 밀어내지 않고 출력을 함께 받는다.
//!   구경마다 세대 번호를 붙여, 같은 터미널을 다시 보거나 다른 터미널로 옮긴 뒤 옛 연결에서 늦게 오는 출력·종료가 새 구경을 건드리지 못하게 한다.
//! - 백프레셔: 데몬 출력 채널은 유한 용량(`sync_channel`)이고 소켓 쓰기 시간 제한이 30초다. 폰이 느려 쓰기가 막히면
//!   데몬 읽기 스레드가 멈추고, 데몬의 기존 버림·`RESYNC` 전체 재생이 처리한다.
//! - 보안: 새 터미널의 폴더는 지금 터미널들의 폴더와 홈 폴더 중에서만 고를 수 있다. `KILL`·`SHUTDOWN`·`STOP_AGENT`는 노출하지 않는다.
use std::collections::HashSet;
use std::io;
use std::net::TcpStream;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use interprocess::local_socket::traits::Stream as _;
use interprocess::local_socket::{SendHalf, Stream};
use paddock_core::agent_model::{ActivityState, StatusState};
use paddock_protocol::frame::Frame;
use paddock_protocol::message::{Attached, List, New, Resize, Resized, TerminalInfo, Watch, kind};
use serde::{Deserialize, Serialize};
use tungstenite::protocol::{Role, WebSocketConfig};
use tungstenite::{Message, WebSocket};

use crate::daemon_link;
use crate::gateway::Gateway;
use crate::log::{self, Event};

/// 연결 유지·한도 규칙.
pub struct RelayLimits;

impl RelayLimits {
    /// 이 시간 동안 브라우저에서 아무것도 안 오면 핑을 보낸다.
    pub const PING_AFTER: Duration = Duration::from_secs(30);
    /// 이 시간 동안 아무것도 못 받으면 연결을 끊는다.
    pub const DROP_AFTER: Duration = Duration::from_secs(90);
    /// 소켓 쓰기 시간 제한(느린 폰이 스레드를 영원히 붙들지 않게).
    pub const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
    /// 수신 루프가 브라우저 읽기와 데몬 이벤트 확인을 번갈아 도는 짧은 읽기 타임아웃.
    pub const POLL_SLICE: Duration = Duration::from_millis(25);
    /// 터미널 목록을 다시 읽는 주기(데몬 판정 주기와 같다).
    pub const LIST_INTERVAL: Duration = Duration::from_secs(2);
    /// 받는 WebSocket 메시지와 프레임의 최대 바이트.
    pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;
    /// 한 번에 터미널로 보낼 수 있는 입력 최대 바이트.
    pub const MAX_INPUT_BYTES: usize = 32 * 1024;
    /// 데몬→브라우저 이벤트 채널 용량. 넘치면 데몬 읽기가 멈춰 데몬의 RESYNC가 동작한다.
    pub const EVENT_CHANNEL_CAPACITY: usize = 256;
}

/// 브라우저에 보내는 터미널 한 줄 요약.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSummary {
    pub id: u32,
    pub folder: String,
    pub cwd: Option<String>,
    pub program: String,
    pub shell: String,
    pub alive: bool,
    pub exit_code: Option<i32>,
    /// `"blocked"` | `"working"` | `"idle"` | `"exited"`.
    pub status: &'static str,
    pub blocked_kind: Option<String>,
    pub cols: u16,
    pub rows: u16,
    /// 이 터미널의 폴더를 이 컴퓨터의 새 터미널 폴더로 쓸 수 있는가(Windows 게이트웨이에서 WSL 터미널의 `/home/…` 같은 경로는 `false`).
    pub cwd_usable_here: bool,
}

/// 브라우저에서 오는 명령.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum ClientCommand {
    Watch { id: u32 },
    Unwatch,
    Input { id: u32, data: String },
    Resize { id: u32, cols: u16, rows: u16 },
    New { cwd: Option<String> },
    List,
}

/// 데몬 읽기 스레드 → WebSocket 소유 스레드로 넘기는 사건. 구경에서 온 사건은 그 구경의 세대 번호(`watch`)를 달고 온다.
enum RelayEvent {
    List(Vec<TerminalSummary>),
    Output { watch: u64, id: u32, bytes: Vec<u8> },
    Resync { watch: u64, id: u32 },
    ReplayEnd { watch: u64, id: u32 },
    Resized { watch: u64, id: u32, cols: u16, rows: u16 },
    Exited { watch: u64, id: u32, code: String },
    StreamClosed { watch: u64 },
    Error { message: String },
}

/// 구경을 시작할 때마다 하나씩 늘려 주는 세대 번호. 같은 터미널을 다시 구경해도 번호가 달라 옛 연결의 사건을 가려낸다.
static NEXT_WATCH_GENERATION: AtomicU64 = AtomicU64::new(1);

/// 현재 구경 중인 터미널 연결 하나.
struct ActiveWatch {
    id: u32,
    /// 이 구경의 세대 번호. 이 번호가 아닌 사건은 버린다.
    generation: u64,
    writer: SendHalf,
    stop_flag: Arc<AtomicBool>,
}

impl ActiveWatch {
    fn close(mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        let _ = Frame::new(kind::BYE, Vec::new()).write_to(&mut self.writer);
    }
}

/// 승격을 마친 소켓으로 WebSocket 중계를 돌린다. 상대가 닫거나 끊거나 조용해지면 돌아온다.
pub fn run(
    stream: TcpStream,
    device_name: &str,
    gateway: &Gateway,
) {
    let _ = stream.set_write_timeout(Some(RelayLimits::WRITE_TIMEOUT));
    let _ = stream.set_read_timeout(Some(RelayLimits::POLL_SLICE));
    let config = WebSocketConfig::default()
        .max_message_size(Some(RelayLimits::MAX_MESSAGE_BYTES))
        .max_frame_size(Some(RelayLimits::MAX_MESSAGE_BYTES));
    let mut socket = WebSocket::from_raw_socket(stream, Role::Server, Some(config));

    let home = home_dir_string();
    let hello = serde_json::json!({
        "type": "hello",
        "device": device_name,
        "version": 1,
        "daemonCompatible": gateway.daemon_compatible,
        "homeDir": home,
    })
    .to_string();
    if socket.send(Message::text(hello)).is_err() {
        return;
    }

    let (event_tx, event_rx) = mpsc::sync_channel::<RelayEvent>(RelayLimits::EVENT_CHANNEL_CAPACITY);
    let mut active_watch: Option<ActiveWatch> = None;
    let mut last_list: Option<Vec<TerminalSummary>> = None;
    let mut last_heard = Instant::now();
    let mut last_ping = Instant::now();
    let mut is_open = true;

    // 2초마다 LIST를 읽어 바뀐 경우에만 이벤트로 넘기는 스레드(브라우저 읽기·입력을 막지 않는다).
    let list_stop = Arc::new(AtomicBool::new(false));
    if gateway.daemon_compatible {
        let tx = event_tx.clone();
        let stop = list_stop.clone();
        std::thread::spawn(move || {
            let mut prev: Option<Vec<TerminalSummary>> = None;
            // 목록용 데몬 연결은 하나를 계속 쓴다. 매번 새로 붙으면 데몬이 연결마다 닫힘 기록을 남겨 기록 파일이 빠르게 큰다.
            let mut link: Option<Stream> = None;
            while !stop.load(Ordering::Relaxed) {
                if link.is_none() {
                    link = daemon_link::connect().ok().map(|opened| opened.stream);
                }
                if let Some(stream) = link.as_mut() {
                    match read_terminal_list(stream) {
                        Ok(list) => {
                            if prev.as_ref() != Some(&list) {
                                prev = Some(list.clone());
                                if tx.send(RelayEvent::List(list)).is_err() {
                                    break;
                                }
                            }
                        }
                        // 끊겼거나 답이 이상하면 이 연결을 버리고 다음 주기에 다시 붙는다.
                        Err(_) => link = None,
                    }
                }
                let mut waited = Duration::ZERO;
                while waited < RelayLimits::LIST_INTERVAL && !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(100));
                    waited += Duration::from_millis(100);
                }
            }
            if let Some(mut stream) = link {
                let _ = Frame::new(kind::BYE, Vec::new()).write_to(&mut stream);
            }
        });
    }

    while is_open {
        // 1. 데몬에서 온 출력·목록 이벤트를 최대 32건씩 비워 브라우저에 보낸다.
        if !drain_events(&mut socket, &event_rx, &mut active_watch, &mut last_list) {
            break;
        }

        // 2. 브라우저에서 온 프레임 하나를 읽는다(짧은 타임아웃으로 이벤트 전달을 막지 않는다).
        match socket.read() {
            Ok(Message::Close(_)) => is_open = false,
            Ok(Message::Pong(_)) | Ok(Message::Ping(_)) => {
                last_heard = Instant::now();
            }
            Ok(Message::Text(text)) => {
                last_heard = Instant::now();
                if !handle_client_text(
                    text.as_str(),
                    device_name,
                    gateway.daemon_compatible,
                    &mut socket,
                    &mut active_watch,
                    &event_tx,
                    &mut last_list,
                    home.as_deref(),
                ) {
                    is_open = false;
                }
            }
            Ok(_) => {
                last_heard = Instant::now();
            }
            Err(tungstenite::Error::Io(error))
                if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) =>
            {
                if last_heard.elapsed() >= RelayLimits::DROP_AFTER {
                    is_open = false;
                } else if last_heard.elapsed() >= RelayLimits::PING_AFTER
                    && last_ping.elapsed() >= RelayLimits::PING_AFTER
                {
                    last_ping = Instant::now();
                    if socket.send(Message::Ping(Vec::new().into())).is_err() {
                        is_open = false;
                    }
                }
            }
            Err(_) => is_open = false,
        }
    }

    list_stop.store(true, Ordering::Relaxed);
    if let Some(watch) = active_watch.take() {
        watch.close();
    }
    let _ = socket.close(None);
    let _ = socket.flush();
}

/// 데몬 이벤트 채널에 쌓인 메시지를 브라우저 WebSocket으로 보낸다. 쓰기 실패 시 `false`.
fn drain_events(
    socket: &mut WebSocket<TcpStream>,
    rx: &Receiver<RelayEvent>,
    active_watch: &mut Option<ActiveWatch>,
    last_list: &mut Option<Vec<TerminalSummary>>,
) -> bool {
    for _ in 0..32 {
        match rx.try_recv() {
            Ok(event) => {
                let current = active_watch.as_ref().map(|w| w.generation);
                let message = match event {
                    RelayEvent::List(list) => {
                        let payload = serde_json::json!({ "type": "list", "terminals": list }).to_string();
                        *last_list = Some(list);
                        Some(Message::text(payload))
                    }
                    RelayEvent::Output { watch, id, bytes } if current == Some(watch) => {
                        let mut frame = Vec::with_capacity(4 + bytes.len());
                        frame.extend_from_slice(&id.to_be_bytes());
                        frame.extend_from_slice(&bytes);
                        Some(Message::Binary(frame.into()))
                    }
                    RelayEvent::Resync { watch, id } if current == Some(watch) => {
                        Some(Message::text(serde_json::json!({ "type": "resync", "id": id }).to_string()))
                    }
                    RelayEvent::ReplayEnd { watch, id } if current == Some(watch) => {
                        Some(Message::text(serde_json::json!({ "type": "replayEnd", "id": id }).to_string()))
                    }
                    RelayEvent::Resized { watch, id, cols, rows } if current == Some(watch) => Some(Message::text(
                        serde_json::json!({ "type": "resized", "id": id, "cols": cols, "rows": rows }).to_string(),
                    )),
                    RelayEvent::Exited { watch, id, code } if current == Some(watch) => {
                        Some(Message::text(serde_json::json!({ "type": "exited", "id": id, "code": code }).to_string()))
                    }
                    // 옛 구경의 종료는 세대가 달라 지금 구경을 지우지 못한다.
                    RelayEvent::StreamClosed { watch } => {
                        if current == Some(watch) {
                            *active_watch = None;
                        }
                        None
                    }
                    RelayEvent::Error { message } => {
                        Some(Message::text(serde_json::json!({ "type": "error", "message": message }).to_string()))
                    }
                    _ => None,
                };
                if let Some(msg) = message
                    && socket.send(msg).is_err()
                {
                    return false;
                }
            }
            Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn handle_client_text(
    text: &str,
    device_name: &str,
    daemon_compatible: bool,
    socket: &mut WebSocket<TcpStream>,
    active_watch: &mut Option<ActiveWatch>,
    event_tx: &SyncSender<RelayEvent>,
    last_list: &mut Option<Vec<TerminalSummary>>,
    home_dir: Option<&str>,
) -> bool {
    let Ok(command) = serde_json::from_str::<ClientCommand>(text) else {
        return send_error(socket, "Invalid command");
    };
    if !daemon_compatible {
        return send_error(socket, "Restart Paddock terminals to enable remote access");
    }

    match command {
        ClientCommand::List => match fetch_terminal_list() {
            Ok(list) => {
                let payload = serde_json::json!({ "type": "list", "terminals": list }).to_string();
                *last_list = Some(list);
                socket.send(Message::text(payload)).is_ok()
            }
            Err(msg) => send_error(socket, &msg),
        },
        ClientCommand::Unwatch => {
            if let Some(watch) = active_watch.take() {
                watch.close();
            }
            true
        }
        ClientCommand::Watch { id } => {
            if let Some(prev) = active_watch.take() {
                prev.close();
            }
            match start_watch(id, event_tx.clone()) {
                Ok((watch, attached)) => {
                    log::write(&Event::TerminalWatched { device: device_name, terminal_id: id });
                    *active_watch = Some(watch);
                    send_watched(socket, &attached)
                }
                Err(msg) => send_error(socket, &msg),
            }
        }
        ClientCommand::Input { id, data } => {
            if data.len() > RelayLimits::MAX_INPUT_BYTES {
                return send_error(socket, "Input is too large");
            }
            if let Some(watch) = active_watch.as_mut().filter(|w| w.id == id)
                && Frame::new(kind::INPUT, data.into_bytes()).write_to(&mut watch.writer).is_err()
            {
                return send_error(socket, "Could not send input to terminal");
            }
            true
        }
        ClientCommand::Resize { id, cols, rows } => {
            let cols = cols.clamp(20, 500);
            let rows = rows.clamp(5, 200);
            if let Some(watch) = active_watch.as_mut().filter(|w| w.id == id) {
                let _ = Frame::json(kind::RESIZE, &Resize { cols, rows }).write_to(&mut watch.writer);
            }
            true
        }
        ClientCommand::New { cwd } => {
            let current_list = last_list.clone().unwrap_or_default();
            let chosen_cwd = match validate_new_cwd(cwd.as_deref(), &current_list, home_dir) {
                Ok(path) => path,
                Err(msg) => return send_error(socket, msg),
            };
            match create_terminal(chosen_cwd) {
                Ok(new_id) => {
                    log::write(&Event::TerminalCreated { device: device_name, terminal_id: new_id });
                    if let Ok(list) = fetch_terminal_list() {
                        let payload = serde_json::json!({ "type": "list", "terminals": list }).to_string();
                        *last_list = Some(list);
                        if socket.send(Message::text(payload)).is_err() {
                            return false;
                        }
                    }
                    if let Some(prev) = active_watch.take() {
                        prev.close();
                    }
                    match start_watch(new_id, event_tx.clone()) {
                        Ok((watch, attached)) => {
                            *active_watch = Some(watch);
                            send_watched(socket, &attached)
                        }
                        Err(msg) => send_error(socket, &msg),
                    }
                }
                Err(msg) => send_error(socket, &msg),
            }
        }
    }
}

/// 구경이 시작됐다는 알림(크기·생존 여부)을 브라우저에 직접 쓴다. 출력 채널을 거치지 않아 채널이 가득 차도 막히지 않는다.
fn send_watched(
    socket: &mut WebSocket<TcpStream>,
    attached: &Attached,
) -> bool {
    let payload = serde_json::json!({
        "type": "watched",
        "id": attached.id,
        "cols": attached.cols,
        "rows": attached.rows,
        "alive": attached.alive,
    })
    .to_string();
    socket.send(Message::text(payload)).is_ok()
}

fn send_error(
    socket: &mut WebSocket<TcpStream>,
    message: &str,
) -> bool {
    let payload = serde_json::json!({ "type": "error", "message": message }).to_string();
    socket.send(Message::text(payload)).is_ok()
}

/// 새 터미널에 허용하는 폴더인지 검사한다: 지금 터미널들의 폴더와 홈 폴더 중에서만 고를 수 있다.
pub fn validate_new_cwd(
    requested: Option<&str>,
    terminals: &[TerminalSummary],
    home_dir: Option<&str>,
) -> Result<Option<String>, &'static str> {
    let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(home_dir.map(str::to_string));
    };
    let mut allowed: HashSet<&str> = HashSet::new();
    if let Some(home) = home_dir {
        allowed.insert(home);
    }
    for term in terminals {
        if let Some(cwd) = term.cwd.as_deref().filter(|_| term.cwd_usable_here) {
            allowed.insert(cwd);
        }
    }
    if allowed.contains(req) { Ok(Some(req.to_string())) } else { Err("Folder is not in the allowed list") }
}

/// 데몬에 새로 붙어 전체 터미널 목록을 한 번 읽고 연결을 닫는다.
pub fn fetch_terminal_list() -> Result<Vec<TerminalSummary>, String> {
    let mut link = daemon_link::connect().map_err(|e| e.to_string())?;
    let list = read_terminal_list(&mut link.stream);
    let _ = Frame::new(kind::BYE, Vec::new()).write_to(&mut link.stream);
    list
}

/// 이미 인사를 마친 데몬 연결로 `LIST`를 보내 정렬된 요약으로 바꾼다. 연결은 닫지 않는다.
fn read_terminal_list(stream: &mut Stream) -> Result<Vec<TerminalSummary>, String> {
    Frame::new(kind::LIST, Vec::new()).write_to(stream).map_err(|e| e.to_string())?;
    let reply = Frame::read_from(stream).map_err(|e| e.to_string())?;
    match reply.kind {
        kind::LIST_REPLY => {
            let list: List = reply.parse_json().map_err(|e| e.to_string())?;
            Ok(summarize_terminals(&list.terminals))
        }
        kind::ERR => Err(reply.as_text()),
        other => Err(format!("Unexpected daemon reply {other}")),
    }
}

/// `TerminalInfo` 목록을 폰 화면용 요약으로 바꾸고(입력 필요 → 작업 중 → 나머지) 정렬한다.
pub fn summarize_terminals(terminals: &[TerminalInfo]) -> Vec<TerminalSummary> {
    let mut items: Vec<TerminalSummary> = terminals.iter().map(summarize_one).collect();
    items.sort_by_key(|item| (status_rank(item.status), item.id));
    items
}

fn status_rank(status: &str) -> u8 {
    match status {
        "blocked" => 0,
        "working" => 1,
        "idle" => 2,
        _ => 3,
    }
}

fn summarize_one(info: &TerminalInfo) -> TerminalSummary {
    let cwd = info.state.as_ref().and_then(|s| s.cwd.clone());
    let folder = cwd
        .as_deref()
        .and_then(|path| {
            let trimmed = path.trim_end_matches(['/', '\\']);
            Path::new(trimmed).file_name().map(|n| n.to_string_lossy().into_owned()).filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| cwd.clone().unwrap_or_else(|| info.shell.clone()));

    let program = info
        .state
        .as_ref()
        .and_then(|s| s.program.clone())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| info.shell.clone());

    let (status, blocked_kind) = if !info.alive {
        ("exited", None)
    } else if let Some(state) = &info.state {
        if let Some(signal) = &state.signal {
            match signal.state {
                StatusState::Blocked => ("blocked", signal.kind.clone()),
                StatusState::Working => ("working", None),
                StatusState::Done | StatusState::Idle | StatusState::Error | StatusState::Clear => ("idle", None),
            }
        } else if state.is_agent {
            match state.activity {
                Some(ActivityState::Working) | Some(ActivityState::Waiting) => ("working", None),
                _ => ("idle", None),
            }
        } else {
            ("idle", None)
        }
    } else {
        ("idle", None)
    };

    let cwd_usable_here = cwd.as_deref().is_some_and(|path| cwd_fits_host(path, cfg!(windows)));

    TerminalSummary {
        id: info.id,
        folder,
        cwd,
        program,
        shell: info.shell.clone(),
        alive: info.alive,
        exit_code: info.exit_code,
        status,
        blocked_kind,
        cols: info.cols,
        rows: info.rows,
        cwd_usable_here,
    }
}

/// 터미널의 폴더 경로가 이 컴퓨터(`host_is_windows`)에서 새 터미널의 폴더로 열리는 꼴인가.
///
/// Windows의 새 터미널은 항상 PowerShell이라 WSL 터미널의 `/home/…` 같은 경로로는 열리지 않는다. 그 반대(Unix 게이트웨이에 `C:\…`)도 같다.
///
/// Examples
/// --------
/// | 경로                   | Windows 컴퓨터 | Unix 컴퓨터 |
/// |------------------------|----------------|-------------|
/// | `C:\Users\me`          | `true`         | `false`     |
/// | `\\server\share`        | `true`         | `false`     |
/// | `/home/me/project`     | `false`        | `true`      |
fn cwd_fits_host(
    path: &str,
    host_is_windows: bool,
) -> bool {
    let bytes = path.as_bytes();
    let looks_windows =
        path.starts_with("\\\\") || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':');
    looks_windows == host_is_windows
}

/// 데몬에 새 구경 연결(`WATCH`)을 열고, 출력을 읽어 `event_tx`로 보내는 스레드를 띄운다.
///
/// 구경 시작 알림(`Attached`)은 채널에 넣지 않고 호출한 쪽에 돌려준다 — 채널은 이 스레드만 비우므로, 출력이 쏟아져 채널이
/// 가득 찼을 때 여기서 막히는 `send`로 알림을 넣으면 호출한 스레드가 영영 멈춘다.
fn start_watch(
    id: u32,
    event_tx: SyncSender<RelayEvent>,
) -> Result<(ActiveWatch, Attached), String> {
    let link = daemon_link::connect().map_err(|e| e.to_string())?;
    let (mut reader, mut writer) = link.stream.split();
    Frame::json(kind::WATCH, &Watch { id }).write_to(&mut writer).map_err(|e| e.to_string())?;

    let first = Frame::read_from(&mut reader).map_err(|e| e.to_string())?;
    let attached: Attached = match first.kind {
        kind::ATTACHED => first.parse_json().map_err(|e| e.to_string())?,
        kind::ERR => {
            let _ = Frame::new(kind::BYE, Vec::new()).write_to(&mut writer);
            return Err(first.as_text());
        }
        other => {
            let _ = Frame::new(kind::BYE, Vec::new()).write_to(&mut writer);
            return Err(format!("Unexpected daemon reply {other}"));
        }
    };

    let generation = NEXT_WATCH_GENERATION.fetch_add(1, Ordering::Relaxed);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let thread_stop = stop_flag.clone();
    std::thread::spawn(move || {
        while !thread_stop.load(Ordering::Relaxed) {
            let Ok(frame) = Frame::read_from(&mut reader) else {
                break;
            };
            let event = match frame.kind {
                kind::REPLAY | kind::OUTPUT => Some(RelayEvent::Output { watch: generation, id, bytes: frame.payload }),
                kind::RESYNC => Some(RelayEvent::Resync { watch: generation, id }),
                kind::REPLAY_END => Some(RelayEvent::ReplayEnd { watch: generation, id }),
                kind::RESIZED => frame.parse_json::<Resized>().ok().map(|r| RelayEvent::Resized {
                    watch: generation,
                    id,
                    cols: r.cols,
                    rows: r.rows,
                }),
                kind::EXITED => Some(RelayEvent::Exited { watch: generation, id, code: frame.as_text() }),
                kind::ERR => Some(RelayEvent::Error { message: frame.as_text() }),
                _ => None,
            };
            if let Some(event) = event {
                // 채널이 가득 차면(느린 폰) 여기서 블록돼 데몬 읽기가 멈추고, 데몬의 기존 RESYNC가 동작한다.
                if event_tx.send(event).is_err() {
                    break;
                }
            }
        }
        let _ = event_tx.send(RelayEvent::StreamClosed { watch: generation });
    });

    Ok((ActiveWatch { id, generation, writer, stop_flag }, attached))
}

/// 데몬에 새 터미널을 만들고 그 번호를 돌려준다. 생성 연결은 바로 닫아(`BYE`) 구경 연결로 이어 붙게 한다.
fn create_terminal(cwd: Option<String>) -> Result<u32, String> {
    let mut link = daemon_link::connect().map_err(|e| e.to_string())?;
    let shell = default_shell_name();
    let env = paddock_core::shared_environment::shared_environment(std::env::vars());
    let request = New { shell, cwd, cols: 80, rows: 24, wsl_distribution: None, launch: None, preload: None, env };
    Frame::json(kind::NEW, &request).write_to(&mut link.stream).map_err(|e| e.to_string())?;
    let reply = Frame::read_from(&mut link.stream).map_err(|e| e.to_string())?;
    let _ = Frame::new(kind::BYE, Vec::new()).write_to(&mut link.stream);
    match reply.kind {
        kind::ATTACHED => {
            let attached: Attached = reply.parse_json().map_err(|e| e.to_string())?;
            Ok(attached.id)
        }
        kind::ERR => Err(reply.as_text()),
        other => Err(format!("Unexpected daemon reply {other}")),
    }
}

fn default_shell_name() -> String {
    #[cfg(windows)]
    {
        "powershell.exe".to_string()
    }
    #[cfg(unix)]
    {
        std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".to_string())
    }
}

fn home_dir_string() -> Option<String> {
    #[cfg(windows)]
    {
        std::env::var("USERPROFILE").ok().filter(|s| !s.is_empty())
    }
    #[cfg(unix)]
    {
        std::env::var("HOME").ok().filter(|s| !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paddock_protocol::message::{Signal, TerminalState};

    fn info(
        id: u32,
        cwd: &str,
        alive: bool,
        state: Option<TerminalState>,
    ) -> TerminalInfo {
        TerminalInfo {
            id,
            pid: 100 + id,
            cols: 80,
            rows: 24,
            alive,
            shell: "bash".into(),
            exit_code: (!alive).then_some(0),
            state: state.or_else(|| {
                Some(TerminalState {
                    id,
                    cwd: Some(cwd.into()),
                    program: Some("claude".into()),
                    is_agent: true,
                    activity: Some(ActivityState::Quiet),
                    finished: false,
                    account: None,
                    conversation: None,
                    signal: None,
                })
            }),
            account: None,
        }
    }

    #[test]
    fn test_summarize_terminals_sorts_blocked_then_working_then_idle_then_exited() {
        let idle = info(1, "/home/u/docs-site", true, None);
        let exited = info(2, "/home/u/old", false, None);
        let working = info(
            3,
            "/home/u/shop-api",
            true,
            Some(TerminalState {
                id: 3,
                cwd: Some("/home/u/shop-api".into()),
                program: Some("codex".into()),
                is_agent: true,
                activity: Some(ActivityState::Working),
                finished: false,
                account: None,
                conversation: None,
                signal: None,
            }),
        );
        let blocked = info(
            4,
            "/home/u/paddock-workspace",
            true,
            Some(TerminalState {
                id: 4,
                cwd: Some("/home/u/paddock-workspace".into()),
                program: Some("claude".into()),
                is_agent: true,
                activity: Some(ActivityState::Quiet),
                finished: false,
                account: None,
                conversation: None,
                signal: Some(Signal { state: StatusState::Blocked, kind: Some("permission".into()) }),
            }),
        );

        let sorted = summarize_terminals(&[idle, exited, working, blocked]);
        let ids: Vec<u32> = sorted.iter().map(|t| t.id).collect();
        let statuses: Vec<&str> = sorted.iter().map(|t| t.status).collect();
        assert_eq!(ids, vec![4, 3, 1, 2]);
        assert_eq!(statuses, vec!["blocked", "working", "idle", "exited"]);
        assert_eq!(sorted[0].folder, "paddock-workspace");
        assert_eq!(sorted[0].blocked_kind.as_deref(), Some("permission"));
    }

    #[test]
    fn test_cwd_fits_host_keeps_only_paths_of_the_same_kind_as_the_computer() {
        assert!(cwd_fits_host(r"C:\Users\me", true));
        assert!(cwd_fits_host(r"\\server\share", true));
        assert!(!cwd_fits_host("/home/me/project", true));
        assert!(cwd_fits_host("/home/me/project", false));
        assert!(!cwd_fits_host(r"C:\Users\me", false));
    }

    #[test]
    fn test_validate_new_cwd_ignores_folders_that_cannot_open_on_this_computer() {
        let mut list = summarize_terminals(&[info(1, "/home/u/proj", true, None)]);
        list[0].cwd_usable_here = false;
        assert!(validate_new_cwd(Some("/home/u/proj"), &list, Some("C:\\Users\\u")).is_err());
    }

    #[test]
    fn test_validate_new_cwd_only_allows_known_terminal_folders_and_home() {
        let list = summarize_terminals(&[info(1, "/home/u/proj", true, None)]);
        assert_eq!(validate_new_cwd(None, &list, Some("/home/u")).unwrap().as_deref(), Some("/home/u"));
        assert_eq!(
            validate_new_cwd(Some("/home/u/proj"), &list, Some("/home/u")).unwrap().as_deref(),
            Some("/home/u/proj")
        );
        assert!(validate_new_cwd(Some("/etc"), &list, Some("/home/u")).is_err());
    }
}
