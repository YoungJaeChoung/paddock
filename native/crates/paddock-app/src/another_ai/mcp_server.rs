//! Paddock 로컬 Streamable-HTTP MCP 서버(`127.0.0.1:0` + Bearer 토큰 인증).
//!
//! 외부 HTTP 크레이트 없이 `std::net::TcpListener`만 사용해 Windows·Linux·macOS 모두에서 동작한다.
//! 작업자 CLI가 `list_tabs` · `ask_partner_async` · `get_partner_status`를 호출하면
//! `paddock_core::another_ai::mcp_bridge::handle_rpc`로 처리하고, 비동기 질문은 `pending_asks` 큐에 쌓는다.
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use paddock_core::another_ai::mcp_bridge::{McpEffect, PartnerStatus, TabSummary, handle_rpc};
use paddock_protocol::shared_config::config_dir;

/// 단일 HTTP 요청 헤더 최대 합계(16 KiB) 및 최대 헤더 줄 수(인증 전 메모리 DoS 방어).
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_HEADER_LINES: usize = 64;
/// 단일 HTTP 요청 본문 최대 크기(64 KiB).
const MAX_BODY_BYTES: usize = 64 * 1024;
/// 대기 큐에 쌓을 수 있는 최대 비동기 파트너 질문 수(폭주 방어).
const MAX_PENDING_ASKS: usize = 32;
/// 동시 처리할 최대 로컬 HTTP 연결 수(스레드 고갈 DoS 방어).
const MAX_CONCURRENT_CONNS: usize = 16;
/// origin별 MCP 비동기 질문 기본 예산 상한(Watchdog 유무와 무관하게 강제).
pub const DEFAULT_MCP_ASK_BUDGET: usize = 5;
/// 소켓 읽기·쓰기 및 전체 요청 시한.
const IO_TIMEOUT: Duration = Duration::from_secs(5);

/// 작업자 AI가 `ask_partner_async`로 요청한 비동기 감수 작업 1건.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedPartnerAsk {
    pub origin_terminal: u32,
    pub target_terminal: Option<u32>,
    pub summary: String,
    pub question: String,
}

/// UI 스레드(`WindowView`)와 MCP 서버 스레드가 공유하는 최신 스냅샷 및 비동기 질문 큐.
#[derive(Debug, Default)]
pub struct McpSnapshot {
    pub tabs: Vec<TabSummary>,
    pub statuses: HashMap<u32, PartnerStatus>,
    pub pending_asks: VecDeque<QueuedPartnerAsk>,
    /// origin별 MCP 비동기 질문 사용 횟수(Watchdog가 없는 탭도 예산을 우회할 수 없게 강제).
    pub ask_counts: HashMap<u32, usize>,
    /// 현재 백그라운드 실행 중인 MCP Fork 작업 수(전역 동시 실행 상한용).
    pub in_flight_total: usize,
    /// 현재 백그라운드 실행 중인 origin별 MCP Fork 작업 집합(origin별 동시 1개 제한).
    pub in_flight_origins: HashMap<u32, usize>,
}

impl McpSnapshot {
    /// 전역·origin 동시 실행 상한과 예산 내에서 실행 가능한 질문만 꺼낸다.
    pub fn pop_runnable_asks(
        &mut self,
        max_total_in_flight: usize,
    ) -> Vec<QueuedPartnerAsk> {
        let mut ready = Vec::new();
        let mut deferred = VecDeque::new();
        while let Some(ask) = self.pending_asks.pop_front() {
            let origin_busy = self.in_flight_origins.get(&ask.origin_terminal).copied().unwrap_or(0) > 0;
            let used = self.ask_counts.get(&ask.origin_terminal).copied().unwrap_or(0);
            if used >= DEFAULT_MCP_ASK_BUDGET {
                // 예산 소진된 요청은 버린다.
                continue;
            }
            if self.in_flight_total >= max_total_in_flight || origin_busy {
                deferred.push_back(ask);
                continue;
            }
            self.in_flight_total += 1;
            *self.in_flight_origins.entry(ask.origin_terminal).or_insert(0) += 1;
            *self.ask_counts.entry(ask.origin_terminal).or_insert(0) += 1;
            ready.push(ask);
        }
        self.pending_asks = deferred;
        ready
    }

    /// 백그라운드 MCP Fork 실행 종료 시 동시 실행 카운터를 회수한다.
    pub fn finish_in_flight(
        &mut self,
        origin_terminal: u32,
    ) {
        self.in_flight_total = self.in_flight_total.saturating_sub(1);
        if let Some(count) = self.in_flight_origins.get_mut(&origin_terminal) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.in_flight_origins.remove(&origin_terminal);
            }
        }
    }
}

struct ConnGuard(Arc<AtomicUsize>);
impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// 백그라운드에서 도는 로컬 MCP 서버. `Drop` 시 리스너 스레드와 생성한 설정 파일을 정리한다.
pub struct PartnerMcpServer {
    addr: SocketAddr,
    token: String,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    config_file: Mutex<Option<PathBuf>>,
}

impl PartnerMcpServer {
    /// `127.0.0.1:0`(임시 포트)에 바인딩하고 랜덤 128비트 Bearer 토큰으로 서버를 띄운다.
    pub fn start(shared: Arc<Mutex<McpSnapshot>>) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind local MCP server failed: {e}"))?;
        let addr = listener.local_addr().map_err(|e| format!("read MCP local_addr failed: {e}"))?;
        let token = format!("{:016x}{:016x}", rand::random::<u64>(), rand::random::<u64>());
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_flag = shutdown.clone();
        let active_conns = Arc::new(AtomicUsize::new(0));
        let expected_auth = format!("Bearer {token}");

        let thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                let Ok(mut stream) = stream else { continue };
                let prev = active_conns.fetch_add(1, Ordering::AcqRel);
                if prev >= MAX_CONCURRENT_CONNS {
                    active_conns.fetch_sub(1, Ordering::AcqRel);
                    write_http(&mut stream, "503 Service Unavailable", r#"{"error":"too many connections"}"#);
                    continue;
                }
                let guard = ConnGuard(active_conns.clone());
                let shared = shared.clone();
                let auth = expected_auth.clone();
                std::thread::spawn(move || {
                    let _guard = guard;
                    handle_connection(stream, &auth, &shared);
                });
            }
        });

        Ok(Self { addr, token, shutdown, thread: Some(thread), config_file: Mutex::new(None) })
    }

    /// CLI가 `--mcp-config`로 바로 읽을 수 있도록 `~/.paddock/config/claude/partner-mcp.json`을 0600 권한으로 기록한다.
    /// 서버가 종료(`Drop`)되면 이 파일도 자동 삭제되어 만료 토큰·죽은 포트가 남지 않는다.
    pub fn write_partner_mcp_config(
        &self,
        origin_terminal: u32,
    ) -> Result<PathBuf, String> {
        let dir = config_dir().join("claude");
        self.write_partner_mcp_config_in(&dir, origin_terminal)
    }

    pub fn write_partner_mcp_config_in(
        &self,
        dir: &Path,
        origin_terminal: u32,
    ) -> Result<PathBuf, String> {
        fs::create_dir_all(dir).map_err(|e| format!("create MCP config dir failed: {e}"))?;
        let path = dir.join("partner-mcp.json");
        let content = self.mcp_config_json(origin_terminal);
        fs::write(&path, content).map_err(|e| format!("write partner-mcp.json failed: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        if let Ok(mut slot) = self.config_file.lock() {
            *slot = Some(path.clone());
        }
        Ok(path)
    }

    /// MCP HTTP 엔드포인트 주소(`http://127.0.0.1:<port>/mcp`).
    pub fn endpoint_url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    pub fn bearer_token(&self) -> &str {
        &self.token
    }

    /// CLI(`claude --mcp-config` 등)에 전달할 MCP 서버 설정 JSON.
    pub fn mcp_config_json(
        &self,
        origin_terminal: u32,
    ) -> String {
        serde_json::json!({
            "mcpServers": {
                "paddock-partner": {
                    "type": "http",
                    "url": format!("{}?origin={origin_terminal}", self.endpoint_url()),
                    "headers": {
                        "Authorization": format!("Bearer {}", self.token)
                    }
                }
            }
        })
        .to_string()
    }
}

impl Drop for PartnerMcpServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        // blocking `accept()`를 즉시 깨워 스레드를 종료한다.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(100));
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        if let Ok(mut slot) = self.config_file.lock()
            && let Some(path) = slot.take()
        {
            let _ = fs::remove_file(path);
        }
    }
}

fn read_bounded_line(
    reader: &mut BufReader<TcpStream>,
    budget: &mut usize,
    deadline: Instant,
) -> Result<String, &'static str> {
    if Instant::now() >= deadline {
        return Err("timeout");
    }
    let mut buf = Vec::new();
    let limit = (*budget).min(4096) as u64;
    let n = reader.take(limit).read_until(b'\n', &mut buf).map_err(|_| "io")?;
    if n == 0 {
        return Ok(String::new());
    }
    if n > *budget || (!buf.ends_with(b"\n") && n as u64 == limit) {
        return Err("header_too_large");
    }
    *budget -= n;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn handle_connection(
    mut stream: TcpStream,
    expected_auth: &str,
    shared: &Arc<Mutex<McpSnapshot>>,
) {
    let deadline = Instant::now() + IO_TIMEOUT;
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let Ok(cloned) = stream.try_clone() else { return };
    let mut reader = BufReader::new(cloned);
    let mut header_budget = MAX_HEADER_BYTES;

    let request_line = match read_bounded_line(&mut reader, &mut header_budget, deadline) {
        Ok(line) if !line.is_empty() => line,
        Ok(_) => return,
        Err("header_too_large") => {
            write_http(&mut stream, "431 Request Header Fields Too Large", r#"{"error":"headers too large"}"#);
            return;
        }
        Err(_) => return,
    };
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        write_http(&mut stream, "400 Bad Request", r#"{"error":"bad request"}"#);
        return;
    }
    let (method, path) = (parts[0], parts[1]);
    if method != "POST" || !path.starts_with("/mcp") {
        write_http(&mut stream, "404 Not Found", r#"{"error":"not found"}"#);
        return;
    }
    let Some(origin_terminal) = parse_origin_query(path) else {
        write_http(&mut stream, "400 Bad Request", r#"{"error":"origin query param is required"}"#);
        return;
    };

    let mut content_len: usize = 0;
    let mut auth_header = String::new();
    for _ in 0..MAX_HEADER_LINES {
        let line = match read_bounded_line(&mut reader, &mut header_budget, deadline) {
            Ok(line) if !line.is_empty() => line,
            Ok(_) => return,
            Err("header_too_large") => {
                write_http(&mut stream, "431 Request Header Fields Too Large", r#"{"error":"headers too large"}"#);
                return;
            }
            Err(_) => return,
        };
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "content-length" {
                content_len = val.parse().unwrap_or(usize::MAX);
            } else if key == "authorization" {
                auth_header = val.to_string();
            }
        }
    }

    if !constant_time_eq(auth_header.as_bytes(), expected_auth.as_bytes()) {
        write_http(&mut stream, "401 Unauthorized", r#"{"error":"unauthorized"}"#);
        return;
    }
    if content_len > MAX_BODY_BYTES {
        write_http(&mut stream, "413 Payload Too Large", r#"{"error":"payload too large"}"#);
        return;
    }
    if Instant::now() >= deadline {
        write_http(&mut stream, "408 Request Timeout", r#"{"error":"request timeout"}"#);
        return;
    }

    let mut body = vec![0u8; content_len];
    if reader.read_exact(&mut body).is_err() {
        write_http(&mut stream, "400 Bad Request", r#"{"error":"incomplete body"}"#);
        return;
    }
    let body_str = String::from_utf8_lossy(&body);

    let reply = {
        let Ok(mut guard) = shared.lock() else {
            write_http(&mut stream, "500 Internal Server Error", r#"{"error":"lock poisoned"}"#);
            return;
        };
        // Watchdog 유무와 무관하게 origin별 MCP 예산 상한을 Status로 합성해 우회를 막는다.
        let used = guard.ask_counts.get(&origin_terminal).copied().unwrap_or(0);
        let status = guard.statuses.get(&origin_terminal).cloned().unwrap_or(PartnerStatus {
            origin_terminal,
            checks_done: used,
            max_checks: DEFAULT_MCP_ASK_BUDGET,
            is_running: guard.in_flight_origins.get(&origin_terminal).copied().unwrap_or(0) > 0,
            is_paused: false,
            pending_issue: None,
        });
        let reply = handle_rpc(&body_str, &guard.tabs, Some(&status));
        if let McpEffect::EnqueueAsyncAsk { target_terminal, summary, question } = &reply.effect
            && guard.pending_asks.len() < MAX_PENDING_ASKS
        {
            guard.pending_asks.push_back(QueuedPartnerAsk {
                origin_terminal,
                target_terminal: *target_terminal,
                summary: summary.clone(),
                question: question.clone(),
            });
        }
        reply
    };

    match reply.response {
        Some(json) => write_http(&mut stream, "200 OK", &json.to_string()),
        None => write_http(&mut stream, "202 Accepted", ""),
    }
}

fn parse_origin_query(path: &str) -> Option<u32> {
    let query = path.split_once('?')?.1;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "origin"
        {
            return v.parse().ok();
        }
    }
    None
}

fn constant_time_eq(
    a: &[u8],
    b: &[u8],
) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn write_http(
    stream: &mut TcpStream,
    status: &str,
    body: &str,
) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http_post(
        addr: SocketAddr,
        path: &str,
        auth: &str,
        body: &str,
    ) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        resp
    }

    #[test]
    fn test_local_mcp_server_auth_and_async_ask_queue() {
        let shared = Arc::new(Mutex::new(McpSnapshot {
            tabs: vec![TabSummary {
                terminal_id: 9,
                name: "claude-review".to_string(),
                provider: "claude".to_string(),
                is_resting: false,
            }],
            ..McpSnapshot::default()
        }));
        let server = PartnerMcpServer::start(shared.clone()).unwrap();
        let auth = format!("Bearer {}", server.bearer_token());

        // origin 누락은 400 거부
        let no_origin = http_post(server.addr, "/mcp", &auth, r#"{"jsonrpc":"2.0","id":0,"method":"tools/list"}"#);
        assert!(no_origin.starts_with("HTTP/1.1 400 Bad Request"), "{no_origin}");

        // 잘못된 토큰은 401 거부
        let unauth = http_post(server.addr, "/mcp?origin=1", "Bearer wrong", r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#);
        assert!(unauth.starts_with("HTTP/1.1 401 Unauthorized"), "{unauth}");

        // 정상 토큰으로 ask_partner_async 호출 → 200 OK + 큐 적재
        let ask_body = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ask_partner_async","arguments":{"target_terminal":9,"summary":"exp 1","question":"any leak?"}}}"#;
        let ok = http_post(server.addr, "/mcp?origin=1", &auth, ask_body);
        assert!(ok.starts_with("HTTP/1.1 200 OK"), "{ok}");
        assert!(ok.contains(r#"\"queued\":true"#), "{ok}");

        let asks = shared.lock().unwrap().pop_runnable_asks(2);
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0].origin_terminal, 1);
        assert_eq!(asks[0].target_terminal, Some(9));
        assert_eq!(asks[0].question, "any leak?");
        shared.lock().unwrap().finish_in_flight(1);

        // partner-mcp.json 기록 및 Drop 시 자동 삭제 확인
        let tmp = tempfile::tempdir().unwrap();
        let cfg_path = server.write_partner_mcp_config_in(tmp.path(), 1).unwrap();
        assert!(cfg_path.is_file());
        let saved = fs::read_to_string(&cfg_path).unwrap();
        assert!(saved.contains("paddock-partner") && saved.contains("?origin=1"), "{saved}");

        // Drop으로 서버와 설정 파일이 깔끔히 종료·삭제되는지 확인
        drop(server);
        assert!(!cfg_path.exists(), "Drop must remove partner-mcp.json");
    }
}
