//! 게이트웨이 실행 파일을 임시 홈에서 실제로 띄워 HTTP·WebSocket·제어 소켓 전 구간을 확인한다.
//!
//! 데몬은 가짜다: `daemon.json`을 쓰고 인사에만 답하는 리스너를 시험 안에서 돌린다. 시험이 띄운 게이트웨이 프로세스만 끝낸다.
// 소켓 파일 경로(`run/daemon.sock`·`run/remote.sock`)를 직접 짚으므로 Unix에서만 돈다. Windows 엔드포인트 규칙은 `paddock-protocol`의 시험이 맡는다.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use interprocess::local_socket::traits::ListenerExt as _;
use paddock_protocol::daemon_info::DaemonInfo;
use paddock_protocol::endpoint::{connect_verified, create_listener};
use paddock_protocol::frame::Frame;
use paddock_protocol::message::{HelloOk, PROTOCOL_VERSION, kind as daemon_kind};
use paddock_protocol::remote_control::{DevicesReply, GatewayStatus, PairingOpened, Revoke, kind};
use paddock_remote::connections::ConnectionLimit;
use paddock_remote::devices::{DeviceCookie, DeviceRecord, hash_token};
use paddock_remote::pairing::PairingRule;
use tungstenite::protocol::Role;
use tungstenite::{Message, WebSocket};

const HOST: &str = "mac.tail1234.ts.net:8443";
const LOGIN: &str = "me@example.com";

/// 인사에만 답하는 가짜 데몬. 버리거나 `drop_connection`을 부르면 게이트웨이의 연결을 끊는다.
struct FakeDaemon {
    close: Sender<()>,
}

impl FakeDaemon {
    fn start(home: &Path) -> Self {
        let native = home.join(".paddock").join("native");
        let endpoint = native.join("run").join("daemon.sock").to_string_lossy().into_owned();
        std::fs::create_dir_all(native.join("run")).unwrap();
        let listener = create_listener(&endpoint).unwrap();
        let info = DaemonInfo {
            pid: std::process::id(),
            endpoint,
            token: "daemon-token".into(),
            fingerprint: "fp".into(),
            started: "now".into(),
            breakaway_denied: false,
        };
        std::fs::write(native.join("daemon.json"), serde_json::to_string(&info).unwrap()).unwrap();
        let (close, closed) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            if let Some(mut stream) = listener.incoming().flatten().next() {
                let hello = Frame::read_from(&mut stream).unwrap();
                assert_eq!(hello.kind, daemon_kind::HELLO);
                let ok =
                    HelloOk { pid: std::process::id(), fingerprint: "fp".into(), protocol_version: PROTOCOL_VERSION };
                Frame::json(daemon_kind::HELLO_OK, &ok).write_to(&mut stream).unwrap();
                // 끊으라는 신호가 올 때까지 연결을 쥔다(신호 보내는 쪽이 사라져도 끊는다).
                let _ = closed.recv();
                drop(stream);
            }
        });
        Self { close }
    }

    fn drop_connection(&self) {
        let _ = self.close.send(());
    }
}

/// 띄운 게이트웨이 프로세스. 버릴 때 그 프로세스만 끝낸다.
struct Gateway {
    child: Child,
    port: u16,
    home: PathBuf,
}

impl Gateway {
    /// `devices_json`이 있으면 시작 전에 기기 목록 파일로 쓴다.
    fn start(
        home: &Path,
        devices_json: Option<String>,
    ) -> Self {
        if let Some(text) = devices_json {
            let dir = home.join(".paddock").join("native").join("remote");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("devices.json"), text).unwrap();
        }
        let mut child = Self::spawn(home, &[]);
        let port = Self::read_port(&mut child);
        Self { child, port, home: home.to_path_buf() }
    }

    fn spawn(
        home: &Path,
        extra_args: &[&str],
    ) -> Child {
        Command::new(env!("CARGO_BIN_EXE_paddock-remote"))
            .args(["--host", HOST, "--login", LOGIN])
            .args(extra_args)
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env_remove("XDG_RUNTIME_DIR")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn paddock-remote")
    }

    fn read_port(child: &mut Child) -> u16 {
        let mut line = String::new();
        BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
        line.trim()
            .rsplit(':')
            .next()
            .and_then(|port| port.parse().ok())
            .unwrap_or_else(|| panic!("no port line: {line:?}"))
    }

    fn control_endpoint(&self) -> String {
        self.home.join(".paddock").join("native").join("run").join("remote.sock").to_string_lossy().into_owned()
    }

    fn control(
        &self,
        kind: u8,
        payload: Vec<u8>,
    ) -> Frame {
        let mut stream = connect_verified(&self.control_endpoint()).expect("control connect");
        Frame::new(kind, payload).write_to(&mut stream).unwrap();
        Frame::read_from(&mut stream).unwrap()
    }

    fn status(&self) -> GatewayStatus {
        self.control(kind::STATUS, Vec::new()).parse_json().unwrap()
    }

    fn open_pairing(&self) -> PairingOpened {
        self.control(kind::OPEN_PAIRING, Vec::new()).parse_json().unwrap()
    }

    fn devices(&self) -> DevicesReply {
        self.control(kind::DEVICES, Vec::new()).parse_json().unwrap()
    }

    fn log_text(&self) -> String {
        std::fs::read_to_string(self.home.join(".paddock/native/logs/remote.log")).unwrap_or_default()
    }

    /// 프로세스가 끝나기를 기다려 종료 코드를 돌려준다. 시간 안에 안 끝나면 `None`이다.
    fn wait_exit(
        &mut self,
        within: Duration,
    ) -> Option<i32> {
        let end = Instant::now() + within;
        let mut code = None;
        while code.is_none() && Instant::now() < end {
            match self.child.try_wait().unwrap() {
                Some(status) => code = Some(status.code().unwrap_or(-1)),
                None => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        code
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 요청 하나를 보내고 응답(상태 코드, 머리 전체, 본문)을 받는다.
struct Response {
    status: u16,
    head: String,
    body: String,
}

fn raw_request(
    port: u16,
    request: &str,
) -> Response {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut bytes = Vec::new();
    let _ = stream.read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.split(' ').nth(1).and_then(|code| code.parse().ok()).unwrap_or(0);
    Response { status, head: head.to_string(), body: body.to_string() }
}

/// 헤더 목록으로 요청 텍스트를 만든다. `None`인 헤더는 빠진다.
fn request_text(
    method: &str,
    path: &str,
    headers: &[(&str, Option<String>)],
    body: &str,
) -> String {
    let mut text = format!("{method} {path} HTTP/1.1\r\n");
    for (name, value) in headers {
        if let Some(value) = value {
            text.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    if !body.is_empty() || method == "POST" {
        text.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    text.push_str("Connection: close\r\n\r\n");
    text.push_str(body);
    text
}

/// 모든 검사를 통과하는 머리에서 `overrides`로 헤더를 바꾸거나(`Some`) 뺀다(`None`).
fn headers_with(overrides: &[(&'static str, Option<String>)]) -> Vec<(&'static str, Option<String>)> {
    let mut headers: Vec<(&'static str, Option<String>)> = vec![
        ("Host", Some(HOST.to_string())),
        ("Tailscale-User-Login", Some(LOGIN.to_string())),
        ("Origin", Some(format!("https://{HOST}"))),
    ];
    for (name, value) in overrides {
        headers.retain(|(existing, _)| existing != name);
        headers.push((name, value.clone()));
    }
    headers
}

fn get(
    port: u16,
    path: &str,
    overrides: &[(&'static str, Option<String>)],
) -> Response {
    raw_request(port, &request_text("GET", path, &headers_with(overrides), ""))
}

fn post_pair(
    port: u16,
    code: &str,
    overrides: &[(&'static str, Option<String>)],
) -> Response {
    let body = format!(r#"{{"code":"{code}","name":"Test phone"}}"#);
    raw_request(port, &request_text("POST", "/pair", &headers_with(overrides), &body))
}

/// 페어링을 마치고 기기 토큰을 돌려준다.
fn pair_device(gateway: &Gateway) -> String {
    let opened = gateway.open_pairing();
    let response = post_pair(gateway.port, &opened.code, &[]);
    assert_eq!(response.status, 200, "{}", response.head);
    cookie_token(&response.head)
}

/// `Set-Cookie` 머리에서 기기 토큰을 꺼낸다.
fn cookie_token(head: &str) -> String {
    let line = head.lines().find(|line| line.starts_with("Set-Cookie: ")).expect("Set-Cookie header");
    line.trim_start_matches("Set-Cookie: ")
        .trim_start_matches(&format!("{}=", DeviceCookie::NAME))
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

/// WebSocket 승격 요청을 보내고 (응답 상태, 이어받은 소켓)을 돌려준다.
fn open_websocket(
    port: u16,
    cookie: Option<String>,
) -> (u16, TcpStream) {
    let mut headers = headers_with(&[]);
    headers.push(("Cookie", cookie));
    headers.push(("Upgrade", Some("websocket".into())));
    headers.push(("Connection", Some("Upgrade".into())));
    headers.push(("Sec-WebSocket-Key", Some("dGhlIHNhbXBsZSBub25jZQ==".into())));
    headers.push(("Sec-WebSocket-Version", Some("13".into())));
    let mut text = String::from("GET /ws HTTP/1.1\r\n");
    for (name, value) in &headers {
        if let Some(value) = value {
            text.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    text.push_str("\r\n");
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    stream.write_all(text.as_bytes()).unwrap();
    // 머리 끝(빈 줄)까지 한 바이트씩 읽는다 — 뒤따르는 WebSocket 프레임을 먹지 않으려는 것이다.
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).unwrap_or(0) == 0 {
            break;
        }
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let status = head.split(' ').nth(1).and_then(|code| code.parse().ok()).unwrap_or(0);
    (status, stream)
}

fn cookie_header(token: &str) -> Option<String> {
    Some(format!("{}={token}", DeviceCookie::NAME))
}

fn new_home() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn record_json(
    token: &str,
    last_seen: u64,
    revoked: Option<u64>,
) -> DeviceRecord {
    DeviceRecord {
        id: format!("id-{last_seen}"),
        name: "Old phone".into(),
        token_hash: hash_token(token),
        created: last_seen,
        last_seen,
        revoked,
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

#[test]
fn test_gate_table_denies_each_wrong_request_and_records_the_reason() {
    let home = new_home();
    let _daemon = FakeDaemon::start(home.path());
    let now = now_secs();
    let thirty_one_days = 31 * 24 * 3600;
    let devices = serde_json::json!({
        "version": 1,
        "devices": [
            record_json("revoked-token", now - 100, Some(now - 50)),
            record_json("expired-token", now - thirty_one_days, None),
        ]
    });
    let gateway = Gateway::start(home.path(), Some(devices.to_string()));
    let port = gateway.port;
    let good_token = pair_device(&gateway);

    // (설명, 응답 상태, 기록에 남을 이유, 요청)
    let ws_cookie = cookie_header;
    let table: Vec<(&str, u16, &str, Response)> = vec![
        ("host wrong", 403, "host-mismatch", get(port, "/", &[("Host", Some("evil.example:8443".into()))])),
        ("host without port", 403, "host-mismatch", get(port, "/", &[("Host", Some("mac.tail1234.ts.net".into()))])),
        ("login missing", 403, "login-missing", get(port, "/", &[("Tailscale-User-Login", None)])),
        (
            "login other",
            403,
            "login-mismatch",
            get(port, "/", &[("Tailscale-User-Login", Some("other@example.com".into()))]),
        ),
        (
            "pair origin wrong",
            403,
            "origin-mismatch",
            post_pair(port, "x", &[("Origin", Some("https://evil.example".into()))]),
        ),
        ("pair origin missing", 403, "origin-missing", post_pair(port, "x", &[("Origin", None)])),
    ];
    for (name, status, reason, response) in &table {
        assert_eq!(response.status, *status, "{name}: {}", response.head);
        assert!(response.body.is_empty(), "{name}: denied requests carry no body");
        assert!(gateway.log_text().contains(&format!(": {reason}")), "{name}: reason {reason} must be logged");
    }

    // WebSocket 쪽 거부(쿠키·폐기·만료·Origin).
    let (status, _) = open_websocket(port, None);
    assert_eq!(status, 401, "cookie missing");
    let (status, _) = open_websocket(port, ws_cookie("never-issued"));
    assert_eq!(status, 401, "unknown token");
    let (status, _) = open_websocket(port, ws_cookie("revoked-token"));
    assert_eq!(status, 401, "revoked token");
    let (status, _) = open_websocket(port, ws_cookie("expired-token"));
    assert_eq!(status, 401, "expired token");
    let log = gateway.log_text();
    for reason in ["token-missing", "token-unknown", "token-revoked", "token-expired"] {
        assert!(log.contains(&format!("denied websocket: {reason}")), "{reason} must be logged:\n{log}");
    }

    // 맞는 토큰은 같은 경로로 열린다.
    let (status, _stream) = open_websocket(port, ws_cookie(&good_token));
    assert_eq!(status, 101);
}

#[test]
fn test_static_page_and_security_headers() {
    let home = new_home();
    let _daemon = FakeDaemon::start(home.path());
    let gateway = Gateway::start(home.path(), None);
    let response = get(gateway.port, "/", &[]);
    assert_eq!(response.status, 200);
    assert!(response.body.contains("Paddock Remote"));
    for header in [
        "Content-Security-Policy: default-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
        "X-Content-Type-Options: nosniff",
        "Referrer-Policy: no-referrer",
    ] {
        assert!(response.head.contains(header), "missing {header}:\n{}", response.head);
    }
    // 정적 화면은 쿠키 없이 열리고, 없는 경로는 Host·로그인을 지난 뒤 404다.
    assert_eq!(get(gateway.port, "/missing", &[]).status, 404);
    assert_eq!(get(gateway.port, "/missing", &[("Host", Some("evil".into()))]).status, 403);
    // 에러 응답에도 보안 헤더가 붙는다.
    assert!(get(gateway.port, "/", &[("Host", None)]).head.contains("nosniff"));
}

#[test]
fn test_pairing_issues_a_cookie_once_and_the_device_can_open_a_websocket_until_revoked() {
    let home = new_home();
    let _daemon = FakeDaemon::start(home.path());
    let gateway = Gateway::start(home.path(), None);
    assert!(!gateway.status().pairing_open);
    let opened = gateway.open_pairing();
    assert_eq!(opened.code.len(), 32);
    assert!(opened.expires_in_secs > 290 && opened.expires_in_secs <= 300);
    assert!(gateway.status().pairing_open);

    let wrong = post_pair(gateway.port, &"0".repeat(32), &[]);
    assert_eq!(wrong.status, 403);
    assert!(!wrong.head.contains("Set-Cookie"));
    let accepted = post_pair(gateway.port, &opened.code, &[]);
    assert_eq!(accepted.status, 200, "{}", accepted.head);
    let set_cookie = accepted.head.lines().find(|line| line.starts_with("Set-Cookie: ")).unwrap().to_string();
    for attribute in ["__Host-paddock-device=", "Path=/", "Secure", "HttpOnly", "SameSite=Strict"] {
        assert!(set_cookie.contains(attribute), "{set_cookie}");
    }
    assert!(!set_cookie.contains("Domain"));
    let token = cookie_token(&accepted.head);
    assert_eq!(token.len(), 64);
    assert_eq!(post_pair(gateway.port, &opened.code, &[]).status, 403, "the code works once");
    assert!(!gateway.status().pairing_open);

    // 기기 목록에는 이름만 있고 토큰은 없다.
    let devices = gateway.devices().devices;
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].name, "Test phone");
    let file = std::fs::read_to_string(home.path().join(".paddock/native/remote/devices.json")).unwrap();
    assert!(!file.contains(&token), "token must not reach the disk");
    assert!(file.contains(&hash_token(&token)));

    // WebSocket: 인사를 받고, 폐기하면 연결이 끊기고, 같은 토큰은 다시 못 쓴다.
    let (status, stream) = open_websocket(gateway.port, cookie_header(&token));
    assert_eq!(status, 101);
    let mut socket = WebSocket::from_raw_socket(stream, Role::Client, None);
    match socket.read().unwrap() {
        Message::Text(text) => {
            let hello: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
            assert_eq!(hello["type"], "hello");
            assert_eq!(hello["device"], "Test phone");
        }
        other => panic!("expected hello, got {other:?}"),
    }
    assert_eq!(gateway.status().n_connections, 1);
    let revoke = Frame::json(kind::REVOKE, &Revoke { id: devices[0].id.clone() });
    let reply = gateway.control(revoke.kind, revoke.payload);
    assert_eq!(reply.kind, kind::OK);
    match socket.read() {
        Ok(Message::Close(_)) | Err(_) => {}
        other => panic!("revoked device's connection must end, got {other:?}"),
    }
    let (status, _) = open_websocket(gateway.port, cookie_header(&token));
    assert_eq!(status, 401);
    assert!(gateway.log_text().contains("denied websocket: token-revoked"));
    assert!(gateway.devices().devices.is_empty());
    let again = gateway.control(kind::REVOKE, serde_json::to_vec(&Revoke { id: devices[0].id.clone() }).unwrap());
    assert_eq!(again.kind, kind::ERR, "revoking twice finds nothing active");
}

#[test]
fn test_session_check_answers_401_only_when_the_device_token_is_not_valid() {
    let home = new_home();
    let _daemon = FakeDaemon::start(home.path());
    let gateway = Gateway::start(home.path(), None);
    let token = pair_device(&gateway);

    assert_eq!(get(gateway.port, "/session", &[("Cookie", cookie_header(&token))]).status, 204);
    assert_eq!(get(gateway.port, "/session", &[]).status, 401, "no cookie");
    assert_eq!(get(gateway.port, "/session", &[("Cookie", cookie_header("not-a-token"))]).status, 401, "unknown token");
    // 기기 문제가 아닌 거부는 401이 아니다: 화면이 페어링 화면으로 오해하지 않게 한다.
    let wrong_host = get(
        gateway.port,
        "/session",
        &[("Cookie", cookie_header(&token)), ("Host", Some("other.example:8443".into()))],
    );
    assert_eq!(wrong_host.status, 403);

    // 브라우저는 같은 주소의 GET에 Origin을 안 붙이므로 없어도 되지만, 붙어 있으면 이 게이트웨이의 주소여야 한다.
    let origin = |value: Option<&str>| {
        get(gateway.port, "/session", &[("Cookie", cookie_header(&token)), ("Origin", value.map(str::to_string))])
    };
    assert_eq!(origin(None).status, 204);
    assert_eq!(origin(Some("https://mac.tail1234.ts.net:8443")).status, 204);
    assert_eq!(origin(Some("https://evil.example")).status, 403);

    let devices = gateway.devices().devices;
    let revoke = Frame::json(kind::REVOKE, &Revoke { id: devices[0].id.clone() });
    assert_eq!(gateway.control(revoke.kind, revoke.payload).kind, kind::OK);
    assert_eq!(get(gateway.port, "/session", &[("Cookie", cookie_header(&token))]).status, 401, "revoked token");
}

#[test]
fn test_window_closes_after_the_failure_cap() {
    let home = new_home();
    let _daemon = FakeDaemon::start(home.path());
    let gateway = Gateway::start(home.path(), None);
    let opened = gateway.open_pairing();
    for _ in 0..PairingRule::MAX_FAILURES {
        assert_eq!(post_pair(gateway.port, &"f".repeat(32), &[]).status, 403);
    }
    let status = gateway.status();
    assert!(!status.pairing_open, "the failure cap closes the window");
    assert_eq!(status.pairing_closed_reason.as_deref(), Some("too-many-failures"));
    let response = post_pair(gateway.port, &opened.code, &[]);
    assert_eq!(response.status, 403, "even the right code is refused afterwards");
    assert!(!response.head.contains("Set-Cookie"));
    assert!(gateway.devices().devices.is_empty());
    assert!(gateway.log_text().contains("pairing failed"));
    // 새 창을 열면 닫힌 이유가 지워진다.
    gateway.open_pairing();
    assert_eq!(gateway.status().pairing_closed_reason, None);
}

#[test]
fn test_log_never_contains_tokens_codes_or_cookies() {
    let home = new_home();
    let _daemon = FakeDaemon::start(home.path());
    let gateway = Gateway::start(home.path(), None);
    let opened = gateway.open_pairing();
    let wrong_code = "abababababababababababababababab";
    post_pair(gateway.port, wrong_code, &[]);
    let token = {
        let response = post_pair(gateway.port, &opened.code, &[]);
        cookie_token(&response.head)
    };
    let attacker_cookie = "attacker-cookie-value-123";
    let (status, stream) = open_websocket(gateway.port, cookie_header(&token));
    assert_eq!(status, 101);
    drop(stream);
    open_websocket(gateway.port, cookie_header(attacker_cookie));
    open_websocket(gateway.port, Some(format!("{}={}; other=zzz-session-9", DeviceCookie::NAME, attacker_cookie)));
    post_pair(gateway.port, "x", &[("Tailscale-User-Login", Some("intruder@example.com".into()))]);
    std::thread::sleep(Duration::from_millis(300));
    let log = gateway.log_text();
    assert!(log.contains("pairing succeeded"), "{log}");
    assert!(log.contains("device connected"), "{log}");
    for secret in [
        opened.code.as_str(),
        wrong_code,
        token.as_str(),
        &hash_token(&token),
        attacker_cookie,
        "zzz-session-9",
        "intruder@example.com",
        DeviceCookie::NAME,
    ] {
        assert!(!log.contains(secret), "log must not contain {secret:?}:\n{log}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(home.path().join(".paddock/native/logs/remote.log")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn test_listens_on_loopback_only() {
    let home = new_home();
    let _daemon = FakeDaemon::start(home.path());
    let gateway = Gateway::start(home.path(), None);
    assert_eq!(gateway.status().port, gateway.port);
    // 이 기계의 바깥 주소(있다면)로는 접속되지 않아야 한다. 패킷을 보내지 않는 UDP 연결로 바깥 주소를 알아낸다.
    let outward = UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| socket.connect("192.0.2.1:9").map(|()| socket))
        .and_then(|socket| socket.local_addr());
    match outward {
        Ok(address) if !address.ip().is_loopback() && !address.ip().is_unspecified() => {
            let target = SocketAddr::new(address.ip(), gateway.port);
            assert!(
                TcpStream::connect_timeout(&target, Duration::from_secs(2)).is_err(),
                "{target} must not accept connections"
            );
        }
        other => eprintln!("no non-loopback address on this machine ({other:?}); only the listener check below runs"),
    }
    // 듣는 소켓 목록에도 127.0.0.1만 있어야 한다(lsof가 있을 때).
    if let Ok(output) = Command::new("lsof")
        .args(["-nP", "-a", "-p", &gateway.child.id().to_string(), "-iTCP", "-sTCP:LISTEN"])
        .output()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        if !text.trim().is_empty() {
            assert!(text.contains(&format!("127.0.0.1:{}", gateway.port)), "{text}");
            assert!(!text.contains(&format!("*:{}", gateway.port)), "{text}");
        }
    }
}

#[test]
fn test_request_limits() {
    let home = new_home();
    let _daemon = FakeDaemon::start(home.path());
    let gateway = Gateway::start(home.path(), None);
    // 머리가 8KiB를 넘으면 431이다.
    let big = format!("GET / HTTP/1.1\r\nHost: {HOST}\r\nX-Pad: {}\r\n\r\n", "a".repeat(9000));
    assert_eq!(raw_request(gateway.port, &big).status, 431);
    // 본문이 상한을 넘는다고 알리면 본문을 읽지 않고 413이다.
    let mut headers = headers_with(&[]);
    headers.push(("Content-Length", Some("100000".into())));
    let mut text = String::from("POST /pair HTTP/1.1\r\n");
    for (name, value) in &headers {
        text.push_str(&format!("{name}: {}\r\n", value.as_deref().unwrap_or("")));
    }
    text.push_str("\r\n");
    assert_eq!(raw_request(gateway.port, &text).status, 413);
    // Content-Length가 없는 POST와 깨진 JSON.
    assert_eq!(raw_request(gateway.port, &text.replace("Content-Length: 100000\r\n", "")).status, 411);
    let broken = request_text("POST", "/pair", &headers_with(&[]), "not json");
    assert_eq!(raw_request(gateway.port, &broken).status, 400);
    // 머리를 끝내지 않고 가만히 있으면 시간 제한 뒤 408이다.
    let started = Instant::now();
    let mut slow = TcpStream::connect(("127.0.0.1", gateway.port)).unwrap();
    slow.write_all(b"GET / HTTP/1.1\r\nHost: ").unwrap();
    slow.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut answer = String::new();
    let _ = slow.read_to_string(&mut answer);
    assert!(answer.starts_with("HTTP/1.1 408"), "{answer}");
    assert!(
        started.elapsed() >= Duration::from_secs(4) && started.elapsed() < Duration::from_secs(8),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn test_control_socket_is_owner_only() {
    let home = new_home();
    let _daemon = FakeDaemon::start(home.path());
    let gateway = Gateway::start(home.path(), None);
    let status = gateway.status();
    assert_eq!(status.expected_host, HOST);
    assert_eq!(status.expected_login, LOGIN);
    assert!(status.daemon_compatible);
    assert_eq!(gateway.control(99, Vec::new()).kind, kind::ERR, "unknown request");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(gateway.control_endpoint()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let dir_mode =
            std::fs::metadata(Path::new(&gateway.control_endpoint()).parent().unwrap()).unwrap().permissions().mode();
        assert_eq!(dir_mode & 0o777, 0o700);
    }
}

#[test]
fn test_second_gateway_is_refused_while_the_first_runs() {
    let home = new_home();
    let _daemon = FakeDaemon::start(home.path());
    let _gateway = Gateway::start(home.path(), None);
    let output = Gateway::spawn(home.path(), &[]).wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("already running"));
}

#[test]
fn test_gateway_exits_when_the_daemon_connection_drops_and_on_stop() {
    let home = new_home();
    let daemon = FakeDaemon::start(home.path());
    let mut gateway = Gateway::start(home.path(), None);
    daemon.drop_connection();
    assert_eq!(gateway.wait_exit(Duration::from_secs(5)), Some(0), "gateway must exit when the daemon link ends");
    assert!(gateway.log_text().contains("gateway stopped: daemon connection lost"));
    assert!(!Path::new(&gateway.control_endpoint()).exists(), "control socket file is removed");

    let home = new_home();
    let _daemon = FakeDaemon::start(home.path());
    let mut gateway = Gateway::start(home.path(), None);
    assert_eq!(gateway.control(kind::STOP, Vec::new()).kind, kind::OK);
    assert_eq!(gateway.wait_exit(Duration::from_secs(5)), Some(0));
    assert!(gateway.log_text().contains("gateway stopped: stop requested"));
}

#[test]
fn test_gateway_does_not_start_without_a_daemon() {
    let home = new_home();
    let output = Gateway::spawn(home.path(), &[]).wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("daemon is not running"));
}

/// 말없는 접속이 인증 전 한도를 채워도 이미 열린 WebSocket은 그 한도를 쓰지 않고, 자리는 첫 바이트 시간 뒤에 비워진다.
#[test]
fn test_idle_sockets_cannot_hold_the_pre_auth_slots_and_websockets_do_not_use_them() {
    let home = new_home();
    let _daemon = FakeDaemon::start(home.path());
    let gateway = Gateway::start(home.path(), None);
    let token = pair_device(&gateway);
    // WebSocket 네 개가 열려 있어도(옛 구현은 이것이 같은 64자리를 썼다) 인증 전 접속 62개 + 정상 요청이 들어간다.
    let mut sockets = Vec::new();
    for _ in 0..ConnectionLimit::PER_DEVICE {
        let (status, stream) = open_websocket(gateway.port, cookie_header(&token));
        assert_eq!(status, 101);
        sockets.push(stream);
    }
    let idle: Vec<TcpStream> = (0..62).map(|_| TcpStream::connect(("127.0.0.1", gateway.port)).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(get(gateway.port, "/", &[]).status, 200, "WebSockets must not count against the pre-auth limit");
    // 아무것도 안 보낸 접속은 첫 바이트 시간(2초) 뒤에 408로 끊겨 자리가 빈다.
    let started = Instant::now();
    let mut first = idle.into_iter().next().unwrap();
    first.set_read_timeout(Some(Duration::from_secs(6))).unwrap();
    let mut answer = String::new();
    let _ = first.read_to_string(&mut answer);
    assert!(answer.starts_with("HTTP/1.1 408"), "{answer}");
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    // 자리를 가득 채웠다 풀린 뒤에는 정상 요청이 다시 된다.
    let full: Vec<TcpStream> = (0..64).map(|_| TcpStream::connect(("127.0.0.1", gateway.port)).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(3000));
    assert_eq!(get(gateway.port, "/", &[]).status, 200);
    drop(full);
}

/// 페어링 거부도 거부 기록과 같은 구간 한도를 받고, 기록 파일은 크기 상한 안에 머문다.
#[test]
fn test_rejected_pairing_requests_do_not_flood_the_log() {
    let home = new_home();
    let _daemon = FakeDaemon::start(home.path());
    let gateway = Gateway::start(home.path(), None);
    for _ in 0..200 {
        assert_eq!(post_pair(gateway.port, &"0".repeat(32), &[]).status, 403);
    }
    let n_lines = gateway.log_text().lines().filter(|line| line.contains("pairing rejected")).count();
    assert!(n_lines <= 20, "{n_lines} pairing-rejected lines for 200 requests");
}

#[test]
fn test_static_assets_serve_css_js_manifest_and_icon() {
    let home = new_home();
    let _daemon = FakeDaemon::start(home.path());
    let gateway = Gateway::start(home.path(), None);
    for (path, content_type) in [
        ("/", "text/html"),
        ("/app.css", "text/css"),
        ("/app.js", "application/javascript"),
        ("/manifest.webmanifest", "application/manifest+json"),
        ("/icon.svg", "image/svg+xml"),
    ] {
        let res = get(gateway.port, path, &[]);
        assert_eq!(res.status, 200, "{path}");
        assert!(res.head.contains(content_type), "{path}: {}", res.head);
        assert!(!res.body.is_empty(), "{path} body must not be empty");
    }
}

/// LIST·WATCH·INPUT·OUTPUT·재접속 재생을 처리하는 다중 연결 테스트 데몬으로 WebSocket 중계 왕복을 검증한다.
#[test]
fn test_relay_watch_input_output_and_reconnect_replay() {
    use paddock_protocol::message::{Attached, List, TerminalInfo, Watch};
    use std::sync::{Arc, Mutex};

    let home = new_home();
    let native = home.path().join(".paddock").join("native");
    let endpoint = native.join("run").join("daemon.sock").to_string_lossy().into_owned();
    std::fs::create_dir_all(native.join("run")).unwrap();
    let listener = create_listener(&endpoint).unwrap();
    let info = DaemonInfo {
        pid: std::process::id(),
        endpoint,
        token: "daemon-token".into(),
        fingerprint: "fp".into(),
        started: "now".into(),
        breakaway_denied: false,
    };
    std::fs::write(native.join("daemon.json"), serde_json::to_string(&info).unwrap()).unwrap();

    let ring = Arc::new(Mutex::new(b"PROMPT$ ".to_vec()));
    let ring_server = ring.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let ring = ring_server.clone();
            std::thread::spawn(move || {
                let Ok(hello) = Frame::read_from(&mut stream) else { return };
                if hello.kind != daemon_kind::HELLO {
                    return;
                }
                let ok =
                    HelloOk { pid: std::process::id(), fingerprint: "fp".into(), protocol_version: PROTOCOL_VERSION };
                if Frame::json(daemon_kind::HELLO_OK, &ok).write_to(&mut stream).is_err() {
                    return;
                }
                while let Ok(req) = Frame::read_from(&mut stream) {
                    match req.kind {
                        daemon_kind::LIST => {
                            let list = List {
                                terminals: vec![TerminalInfo {
                                    id: 7,
                                    pid: 1007,
                                    cols: 80,
                                    rows: 24,
                                    alive: true,
                                    shell: "bash".into(),
                                    exit_code: None,
                                    state: None,
                                    account: None,
                                }],
                            };
                            let _ = Frame::json(daemon_kind::LIST_REPLY, &list).write_to(&mut stream);
                        }
                        daemon_kind::WATCH => {
                            let watch: Watch = req.parse_json().unwrap();
                            let attached = Attached { id: watch.id, pid: 1007, cols: 80, rows: 24, alive: true };
                            let _ = Frame::json(daemon_kind::ATTACHED, &attached).write_to(&mut stream);
                            let snapshot = ring.lock().unwrap().clone();
                            let _ = Frame::new(daemon_kind::REPLAY, snapshot).write_to(&mut stream);
                            let _ = Frame::new(daemon_kind::REPLAY_END, Vec::new()).write_to(&mut stream);
                        }
                        daemon_kind::INPUT => {
                            let mut data = req.payload;
                            ring.lock().unwrap().extend_from_slice(&data);
                            data.extend_from_slice(b":ECHOED");
                            ring.lock().unwrap().extend_from_slice(b":ECHOED");
                            let _ = Frame::new(daemon_kind::OUTPUT, data).write_to(&mut stream);
                        }
                        daemon_kind::BYE => break,
                        _ => {}
                    }
                }
            });
        }
    });

    let gateway = Gateway::start(home.path(), None);
    let token = pair_device(&gateway);

    // 1차 연결: hello → list → watch → input → 바이너리 출력 수신.
    let (status, stream) = open_websocket(gateway.port, cookie_header(&token));
    assert_eq!(status, 101);
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut socket = WebSocket::from_raw_socket(stream, Role::Client, None);

    // hello 수신
    let hello_msg = socket.read().unwrap();
    assert!(hello_msg.to_text().unwrap().contains("\"type\":\"hello\""));

    // watch 전송 후 재생 + 입력 왕복 확인
    socket.send(Message::text(r#"{"type":"watch","id":7}"#)).unwrap();
    socket.send(Message::text(r#"{"type":"input","id":7,"data":"hello-phone"}"#)).unwrap();

    let mut received_bytes = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        match socket.read() {
            Ok(Message::Binary(bin)) if bin.len() > 4 => {
                let id = u32::from_be_bytes([bin[0], bin[1], bin[2], bin[3]]);
                assert_eq!(id, 7);
                received_bytes.extend_from_slice(&bin[4..]);
                if String::from_utf8_lossy(&received_bytes).contains("hello-phone:ECHOED") {
                    break;
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&received_bytes);
    assert!(text.contains("PROMPT$ "), "{text}");
    assert!(text.contains("hello-phone:ECHOED"), "{text}");
    drop(socket);

    // 2차 재접속: 다시 watch하면 이전 출력이 링에서 그대로 재생된다.
    let (status, stream2) = open_websocket(gateway.port, cookie_header(&token));
    assert_eq!(status, 101);
    stream2.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut socket2 = WebSocket::from_raw_socket(stream2, Role::Client, None);
    let _ = socket2.read().unwrap(); // hello
    socket2.send(Message::text(r#"{"type":"watch","id":7}"#)).unwrap();
    let mut replayed = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        match socket2.read() {
            Ok(Message::Binary(bin)) if bin.len() > 4 => {
                replayed.extend_from_slice(&bin[4..]);
                if String::from_utf8_lossy(&replayed).contains("hello-phone:ECHOED") {
                    break;
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    assert!(String::from_utf8_lossy(&replayed).contains("hello-phone:ECHOED"));
}

/// 중계 흐름 시험: 여러 연결을 받는 가짜 데몬으로 구경 전환·같은 터미널 다시 보기·목록 연결 재사용을 확인한다.
mod relay_flows {
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use interprocess::local_socket::traits::Stream as _;
    use paddock_protocol::message::{Attached, List, TerminalInfo, Watch};

    use super::*;

    /// 가짜 데몬이 세는 값.
    struct DaemonCounters {
        /// 지금 열려 있는 구경(`WATCH`를 보낸) 연결 수.
        n_open_watches: AtomicUsize,
        /// 인사를 마친 연결의 누적 수.
        n_accepted: AtomicUsize,
    }

    /// LIST(터미널 7·8)·WATCH·INPUT·BYE에 답하는 가짜 데몬. `flood_id`를 구경하면 연결이 닫힐 때까지 OUTPUT을 쉬지 않고 보낸다.
    fn start_scripted_daemon(
        home: &Path,
        flood_id: Option<u32>,
    ) -> Arc<DaemonCounters> {
        let native = home.join(".paddock").join("native");
        let endpoint = native.join("run").join("daemon.sock").to_string_lossy().into_owned();
        std::fs::create_dir_all(native.join("run")).unwrap();
        let listener = create_listener(&endpoint).unwrap();
        let info = DaemonInfo {
            pid: std::process::id(),
            endpoint,
            token: "daemon-token".into(),
            fingerprint: "fp".into(),
            started: "now".into(),
            breakaway_denied: false,
        };
        std::fs::write(native.join("daemon.json"), serde_json::to_string(&info).unwrap()).unwrap();
        let counters =
            Arc::new(DaemonCounters { n_open_watches: AtomicUsize::new(0), n_accepted: AtomicUsize::new(0) });
        let shared = counters.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let counters = shared.clone();
                std::thread::spawn(move || serve_connection(stream, flood_id, &counters));
            }
        });
        counters
    }

    fn serve_connection(
        stream: interprocess::local_socket::Stream,
        flood_id: Option<u32>,
        counters: &DaemonCounters,
    ) {
        let (mut reader, writer) = stream.split();
        let writer = Arc::new(std::sync::Mutex::new(writer));
        let Ok(hello) = Frame::read_from(&mut reader) else { return };
        if hello.kind != daemon_kind::HELLO {
            return;
        }
        let ok = HelloOk { pid: std::process::id(), fingerprint: "fp".into(), protocol_version: PROTOCOL_VERSION };
        if Frame::json(daemon_kind::HELLO_OK, &ok).write_to(&mut *writer.lock().unwrap()).is_err() {
            return;
        }
        counters.n_accepted.fetch_add(1, Ordering::SeqCst);
        let stop = Arc::new(AtomicBool::new(false));
        let mut watched = false;
        while let Ok(request) = Frame::read_from(&mut reader) {
            match request.kind {
                daemon_kind::LIST => {
                    let term = |id: u32| TerminalInfo {
                        id,
                        pid: 1000 + id,
                        cols: 80,
                        rows: 24,
                        alive: true,
                        shell: "bash".into(),
                        exit_code: None,
                        state: None,
                        account: None,
                    };
                    let list = List { terminals: vec![term(7), term(8)] };
                    let _ = Frame::json(daemon_kind::LIST_REPLY, &list).write_to(&mut *writer.lock().unwrap());
                }
                daemon_kind::WATCH => {
                    let watch: Watch = request.parse_json().unwrap();
                    watched = true;
                    counters.n_open_watches.fetch_add(1, Ordering::SeqCst);
                    {
                        let mut w = writer.lock().unwrap();
                        let attached = Attached { id: watch.id, pid: 1000 + watch.id, cols: 80, rows: 24, alive: true };
                        let _ = Frame::json(daemon_kind::ATTACHED, &attached).write_to(&mut *w);
                        let _ =
                            Frame::new(daemon_kind::REPLAY, format!("R{};", watch.id).into_bytes()).write_to(&mut *w);
                        let _ = Frame::new(daemon_kind::REPLAY_END, Vec::new()).write_to(&mut *w);
                    }
                    if Some(watch.id) == flood_id {
                        let writer = writer.clone();
                        let stop = stop.clone();
                        std::thread::spawn(move || {
                            while !stop.load(Ordering::Relaxed) {
                                if Frame::new(daemon_kind::OUTPUT, b"x".to_vec())
                                    .write_to(&mut *writer.lock().unwrap())
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        });
                    }
                }
                daemon_kind::INPUT => {
                    let mut data = request.payload;
                    data.extend_from_slice(b":ECHOED");
                    let _ = Frame::new(daemon_kind::OUTPUT, data).write_to(&mut *writer.lock().unwrap());
                }
                daemon_kind::BYE => break,
                _ => {}
            }
        }
        stop.store(true, Ordering::Relaxed);
        if watched {
            counters.n_open_watches.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn open_client(
        gateway: &Gateway,
        token: &str,
    ) -> WebSocket<TcpStream> {
        let (status, stream) = open_websocket(gateway.port, cookie_header(token));
        assert_eq!(status, 101);
        stream.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        let mut socket = WebSocket::from_raw_socket(stream, Role::Client, None);
        loop {
            match socket.read() {
                Ok(Message::Text(text)) if text.as_str().contains("\"hello\"") => break,
                Ok(_) | Err(tungstenite::Error::Io(_)) => {}
                Err(error) => panic!("{error:?}"),
            }
        }
        socket
    }

    /// 받은 것(글 메시지, 터미널별 바이너리 바이트)을 `until`이 참이 되거나 `within`이 지날 때까지 모은다.
    fn read_until(
        socket: &mut WebSocket<TcpStream>,
        within: Duration,
        until: impl Fn(&[String], &HashMap<u32, Vec<u8>>) -> bool,
    ) -> (Vec<String>, HashMap<u32, Vec<u8>>) {
        let mut texts = Vec::new();
        let mut bins: HashMap<u32, Vec<u8>> = HashMap::new();
        let end = Instant::now() + within;
        while Instant::now() < end && !until(&texts, &bins) {
            match socket.read() {
                Ok(Message::Text(text)) => texts.push(text.as_str().to_string()),
                Ok(Message::Binary(bytes)) if bytes.len() >= 4 => {
                    let id = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                    let seen = bins.entry(id).or_default();
                    if seen.len() < 4096 {
                        seen.extend_from_slice(&bytes[4..]);
                    }
                }
                Ok(_) | Err(tungstenite::Error::Io(_)) => {}
                Err(_) => break,
            }
        }
        (texts, bins)
    }

    fn has_text(
        texts: &[String],
        needle: &str,
    ) -> bool {
        texts.iter().any(|text| text.contains(needle))
    }

    fn bytes_contain(
        bins: &HashMap<u32, Vec<u8>>,
        id: u32,
        needle: &str,
    ) -> bool {
        bins.get(&id).is_some_and(|bytes| String::from_utf8_lossy(bytes).contains(needle))
    }

    #[test]
    fn test_switching_terminals_while_the_watched_one_floods_output_still_shows_the_new_one() {
        let home = new_home();
        let counters = start_scripted_daemon(home.path(), Some(7));
        let gateway = Gateway::start(home.path(), None);
        let token = pair_device(&gateway);
        let mut socket = open_client(&gateway, &token);

        socket.send(Message::text(r#"{"type":"watch","id":7}"#)).unwrap();
        read_until(&mut socket, Duration::from_secs(1), |_, _| false);

        // 출력이 쏟아지는 7에서 8로 옮긴다. 8의 구경 시작 알림과 재생이 와야 한다.
        socket.send(Message::text(r#"{"type":"watch","id":8}"#)).unwrap();
        let (texts, bins) = read_until(&mut socket, Duration::from_secs(5), |texts, bins| {
            has_text(texts, r#""type":"watched","id":8"#) && bytes_contain(bins, 8, "R8;")
        });
        assert!(has_text(&texts, r#""type":"watched","id":8"#), "no watched(8): {texts:?}");
        assert!(bytes_contain(&bins, 8, "R8;"), "no replay of 8");

        // 클라이언트가 끊으면 연결 자리와 데몬 쪽 구경 연결이 모두 풀린다.
        drop(socket);
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end
            && (gateway.status().n_connections != 0 || counters.n_open_watches.load(Ordering::SeqCst) != 0)
        {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(gateway.status().n_connections, 0, "connection slot leaked");
        assert_eq!(counters.n_open_watches.load(Ordering::SeqCst), 0, "daemon watch connection leaked");
    }

    #[test]
    fn test_watching_the_same_terminal_again_keeps_output_and_input_working() {
        let home = new_home();
        let _counters = start_scripted_daemon(home.path(), None);
        let gateway = Gateway::start(home.path(), None);
        let token = pair_device(&gateway);
        let mut socket = open_client(&gateway, &token);

        socket.send(Message::text(r#"{"type":"watch","id":7}"#)).unwrap();
        let (_, bins) = read_until(&mut socket, Duration::from_secs(3), |_, bins| bytes_contain(bins, 7, "R7;"));
        assert!(bytes_contain(&bins, 7, "R7;"));

        // 목록으로 돌아갔다가 같은 카드를 다시 누른 것과 같다: 같은 번호를 다시 구경한다.
        socket.send(Message::text(r#"{"type":"watch","id":7}"#)).unwrap();
        let (texts, bins) = read_until(&mut socket, Duration::from_secs(3), |texts, bins| {
            has_text(texts, r#""type":"watched","id":7"#) && bytes_contain(bins, 7, "R7;")
        });
        assert!(has_text(&texts, r#""type":"watched","id":7"#), "no watched(7) after rewatch: {texts:?}");
        assert!(bytes_contain(&bins, 7, "R7;"), "no replay after rewatch");

        socket.send(Message::text(r#"{"type":"input","id":7,"data":"ping"}"#)).unwrap();
        let (texts, bins) =
            read_until(&mut socket, Duration::from_secs(3), |_, bins| bytes_contain(bins, 7, "ping:ECHOED"));
        assert!(bytes_contain(&bins, 7, "ping:ECHOED"), "input was dropped after rewatch; texts: {texts:?}");
    }

    #[test]
    fn test_list_polling_reuses_one_daemon_connection() {
        let home = new_home();
        let counters = start_scripted_daemon(home.path(), None);
        let gateway = Gateway::start(home.path(), None);
        let token = pair_device(&gateway);
        let mut socket = open_client(&gateway, &token);

        // 목록 읽기 주기(2초)를 두 번 넘기는 동안 바뀌는 것이 없어도 읽기는 계속 돈다.
        read_until(&mut socket, Duration::from_millis(4500), |_, _| false);
        // 게이트웨이 자신의 제어 연결 하나와 목록용 연결 하나면 된다. 주기마다 새로 붙으면 이 수가 는다.
        let n_accepted = counters.n_accepted.load(Ordering::SeqCst);
        assert!(n_accepted <= 3, "list polling opened {n_accepted} daemon connections");
    }
}

/// 게이트웨이의 `tailscale serve` 정리 시험: 가짜 `tailscale` 명령(서 있는 항목을 파일로 기억한다)과 임시 홈에서 게이트웨이를 Tailscale 모드로 띄운다.
mod serve_cleanup {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::mpsc::channel;

    use super::*;

    const FAKE_TAILSCALE: &str = r#"#!/bin/bash
dir="$FAKE_TS_DIR"
echo "$*" >> "$dir/calls.log"
case "$1" in
  status)
    if [ -e "$dir/hang" ]; then echo $$ >> "$dir/pids"; exec sleep 600; fi
    if [ -e "$dir/stopped" ]; then echo '{"BackendState":"Stopped"}'; exit 0; fi
    echo '{"BackendState":"Running","Self":{"DNSName":"mac.tail1234.ts.net.","UserID":1},"CertDomains":["mac.tail1234.ts.net"],"User":{"1":{"LoginName":"me@example.com"}}}'
    ;;
  serve)
    case "$2" in
      status)
        if [ -e "$dir/serve-status-fails" ]; then echo "serve status error" >&2; exit 1; fi
        if [ -e "$dir/serve.json" ]; then cat "$dir/serve.json"; else echo '{}'; fi ;;
      --bg)
        echo "{\"TCP\":{\"8443\":{\"HTTPS\":true}},\"Web\":{\"mac.tail1234.ts.net:8443\":{\"Handlers\":{\"/\":{\"Proxy\":\"$4\"}}}}}" > "$dir/serve.json"
        if [ -e "$dir/hang-serve" ]; then echo $$ >> "$dir/pids"; exec sleep 600; fi
        echo ok ;;
      *)
        if [ "$3" = "off" ]; then
          if [ -e "$dir/off-fails" ]; then echo "serve error" >&2; exit 1; fi
          rm -f "$dir/serve.json"
        fi
        echo ok ;;
    esac
    ;;
esac
"#;

    /// 가짜 명령이 쓰는 폴더와 임시 홈.
    struct Setup {
        home: tempfile::TempDir,
        fake_dir: PathBuf,
        /// 게이트웨이가 붙들 가짜 데몬 연결을 시험이 끝날 때까지 쥔다.
        _daemon: FakeDaemon,
    }

    impl Setup {
        fn new() -> Self {
            let home = new_home();
            let fake_dir = home.path().join("fake-tailscale");
            std::fs::create_dir_all(fake_dir.join("bin")).unwrap();
            let cli = fake_dir.join("bin").join("tailscale");
            std::fs::write(&cli, FAKE_TAILSCALE).unwrap();
            std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
            let daemon = FakeDaemon::start(home.path());
            Self { home, fake_dir, _daemon: daemon }
        }

        fn command(&self) -> Command {
            let mut command = Command::new(env!("CARGO_BIN_EXE_paddock-remote"));
            let path = format!("{}:/usr/bin:/bin", self.fake_dir.join("bin").display());
            command
                .env("HOME", self.home.path())
                .env("USERPROFILE", self.home.path())
                .env("PATH", path)
                .env("FAKE_TS_DIR", &self.fake_dir)
                .env_remove("XDG_RUNTIME_DIR")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            command
        }

        fn flag(
            &self,
            name: &str,
            on: bool,
        ) {
            let path = self.fake_dir.join(name);
            if on {
                std::fs::write(path, "").unwrap();
            } else {
                let _ = std::fs::remove_file(path);
            }
        }

        fn calls(&self) -> String {
            std::fs::read_to_string(self.fake_dir.join("calls.log")).unwrap_or_default()
        }

        fn serve_entry_exists(&self) -> bool {
            self.fake_dir.join("serve.json").exists()
        }

        fn owner_path(&self) -> PathBuf {
            self.home.path().join(".paddock/native/remote/serve-owner.json")
        }

        fn control(
            &self,
            request: u8,
        ) -> Frame {
            let endpoint = self.home.path().join(".paddock/native/run/remote.sock").to_string_lossy().into_owned();
            let mut stream = connect_verified(&endpoint).unwrap();
            Frame::new(request, Vec::new()).write_to(&mut stream).unwrap();
            Frame::read_from(&mut stream).unwrap()
        }

        /// 게이트웨이를 Tailscale 모드로 띄워 시작 줄을 읽는다. 시작 줄이 `within` 안에 안 오면 `None`이다.
        fn start_gateway(
            &self,
            within: Duration,
        ) -> (Child, Option<u16>) {
            let mut child = self.command().spawn().expect("spawn paddock-remote");
            let mut stdout = child.stdout.take().unwrap();
            let (sender, receiver) = channel();
            std::thread::spawn(move || {
                let mut line = String::new();
                let _ = BufReader::new(&mut stdout).read_line(&mut line);
                let _ = sender.send(line);
            });
            let port = receiver
                .recv_timeout(within)
                .ok()
                .and_then(|line| line.trim().rsplit(':').next().and_then(|p| p.parse().ok()));
            (child, port)
        }

        /// `--release-serve`로 기록된 항목을 거두는 실행을 돌려 종료 코드를 받는다.
        fn release_serve(&self) -> Option<i32> {
            self.command().arg("--release-serve").status().unwrap().code()
        }
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            // 멈춘 가짜 명령 중 이 시험이 띄운 것만 끝낸다.
            for pid in std::fs::read_to_string(self.fake_dir.join("pids")).unwrap_or_default().lines() {
                let _ = Command::new("kill").arg(pid.trim()).stderr(Stdio::null()).status();
            }
        }
    }

    fn wait_exit(
        child: &mut Child,
        within: Duration,
    ) -> Option<i32> {
        let end = Instant::now() + within;
        let mut code = None;
        while code.is_none() && Instant::now() < end {
            match child.try_wait().unwrap() {
                Some(status) => code = Some(status.code().unwrap_or(-1)),
                None => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        code
    }

    #[test]
    fn test_killed_gateway_leaves_the_entry_and_the_next_release_retracts_it() {
        let setup = Setup::new();
        let (mut child, port) = setup.start_gateway(Duration::from_secs(10));
        assert!(port.is_some(), "gateway did not start");
        assert!(setup.serve_entry_exists());
        assert!(setup.owner_path().exists());

        // 비정상 종료(로그오프·작업 끝내기에 해당): 정리 없이 사라진다.
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(setup.serve_entry_exists(), "entry should remain after a killed gateway");

        assert_eq!(setup.release_serve(), Some(0));
        assert!(!setup.serve_entry_exists(), "release did not retract the entry; calls: {}", setup.calls());
        assert!(!setup.owner_path().exists(), "owner record remained");
    }

    #[test]
    fn test_stopping_while_tailscale_is_off_still_retracts_the_entry() {
        let setup = Setup::new();
        let (mut child, port) = setup.start_gateway(Duration::from_secs(10));
        assert!(port.is_some());
        assert!(setup.serve_entry_exists());

        // Tailscale을 끈 뒤 상태를 다시 읽고, 원격을 끈다.
        setup.flag("stopped", true);
        let _ = setup.control(kind::REFRESH_TAILSCALE);
        let _ = setup.control(kind::STOP);
        assert_eq!(wait_exit(&mut child, Duration::from_secs(10)), Some(0));

        assert!(!setup.serve_entry_exists(), "entry remained after stop; calls: {}", setup.calls());
        assert!(!setup.owner_path().exists());
    }

    #[test]
    fn test_failed_retraction_keeps_the_record_so_the_next_release_can_retry() {
        let setup = Setup::new();
        let (mut child, port) = setup.start_gateway(Duration::from_secs(10));
        assert!(port.is_some());

        setup.flag("off-fails", true);
        let _ = setup.control(kind::STOP);
        assert_eq!(wait_exit(&mut child, Duration::from_secs(10)), Some(0));
        assert!(setup.serve_entry_exists());
        assert!(setup.owner_path().exists(), "the record must stay when retraction failed");

        assert_ne!(setup.release_serve(), Some(0), "release must report the failure");
        assert!(setup.owner_path().exists());

        setup.flag("off-fails", false);
        assert_eq!(setup.release_serve(), Some(0));
        assert!(!setup.serve_entry_exists());
        assert!(!setup.owner_path().exists());
    }

    #[test]
    fn test_release_leaves_an_entry_that_is_no_longer_ours() {
        let setup = Setup::new();
        // 기록은 있지만 그 포트의 항목은 지금 다른 로컬 포트를 가리킨다(사용자가 직접 바꿨다).
        std::fs::create_dir_all(setup.owner_path().parent().unwrap()).unwrap();
        std::fs::write(setup.owner_path(), r#"{"https_port":8443,"local_port":40000}"#).unwrap();
        let foreign = r#"{"TCP":{"8443":{"HTTPS":true}},"Web":{"mac.tail1234.ts.net:8443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:3000"}}}}}"#;
        std::fs::write(setup.fake_dir.join("serve.json"), foreign).unwrap();

        assert_eq!(setup.release_serve(), Some(0));
        assert!(!setup.calls().contains("off"), "someone else's entry was touched: {}", setup.calls());
        assert!(setup.serve_entry_exists());
        assert!(!setup.owner_path().exists(), "a record that no longer matches anything should be dropped");
    }

    #[test]
    fn test_release_without_a_record_runs_no_tailscale_command() {
        let setup = Setup::new();
        std::fs::write(setup.fake_dir.join("serve.json"), "{}").unwrap();

        assert_eq!(setup.release_serve(), Some(0));
        assert_eq!(setup.calls(), "", "no record, so no tailscale command may run");
    }

    #[test]
    fn test_a_tailscale_command_that_never_answers_does_not_block_the_gateway_start() {
        let setup = Setup::new();
        setup.flag("hang", true);
        let started = Instant::now();
        let (mut child, port) = setup.start_gateway(Duration::from_secs(20));
        let elapsed = started.elapsed();
        let _ = child.kill();
        let _ = child.wait();
        assert!(port.is_some(), "gateway did not start within 20s while tailscale hangs");
        assert!(elapsed < Duration::from_secs(15), "start took {elapsed:?}");
    }

    #[test]
    fn test_serve_open_that_timed_out_but_took_effect_is_still_recorded_and_retracted() {
        let setup = Setup::new();
        setup.flag("hang-serve", true);
        // `serve --bg`가 시간 제한(30초)을 넘기지만 항목은 이미 열려 있다.
        let (mut child, port) = setup.start_gateway(Duration::from_secs(60));
        assert!(port.is_some(), "gateway did not start");
        assert!(setup.serve_entry_exists());
        assert!(setup.owner_path().exists(), "an open that took effect must be recorded; calls: {}", setup.calls());

        let _ = setup.control(kind::STOP);
        assert_eq!(wait_exit(&mut child, Duration::from_secs(15)), Some(0));
        assert!(!setup.serve_entry_exists(), "entry remained after stop");
    }

    #[test]
    fn test_release_does_not_touch_someone_elses_entry_while_tailscale_is_off() {
        let setup = Setup::new();
        std::fs::create_dir_all(setup.owner_path().parent().unwrap()).unwrap();
        std::fs::write(setup.owner_path(), r#"{"https_port":8443,"local_port":40000}"#).unwrap();
        let foreign = r#"{"TCP":{"8443":{"HTTPS":true}},"Web":{"mac.tail1234.ts.net:8443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:3000"}}}}}"#;
        std::fs::write(setup.fake_dir.join("serve.json"), foreign).unwrap();
        setup.flag("stopped", true);

        assert_eq!(setup.release_serve(), Some(0));
        assert!(!setup.calls().contains("off"), "someone else's entry was turned off: {}", setup.calls());
        assert!(setup.serve_entry_exists());
        assert!(!setup.owner_path().exists());
    }

    #[test]
    fn test_release_keeps_the_record_and_turns_nothing_off_when_the_target_cannot_be_read() {
        let setup = Setup::new();
        std::fs::create_dir_all(setup.owner_path().parent().unwrap()).unwrap();
        std::fs::write(setup.owner_path(), r#"{"https_port":8443,"local_port":40000}"#).unwrap();
        let ours = r#"{"TCP":{"8443":{"HTTPS":true}},"Web":{"mac.tail1234.ts.net:8443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:40000"}}}}}"#;
        std::fs::write(setup.fake_dir.join("serve.json"), ours).unwrap();
        setup.flag("stopped", true);
        setup.flag("serve-status-fails", true);

        assert_ne!(setup.release_serve(), Some(0));
        assert!(!setup.calls().contains("off"), "turned off without knowing the target: {}", setup.calls());
        assert!(setup.owner_path().exists(), "the record must stay for the next try");

        setup.flag("serve-status-fails", false);
        assert_eq!(setup.release_serve(), Some(0));
        assert!(!setup.serve_entry_exists());
        assert!(!setup.owner_path().exists());
    }

    #[test]
    fn test_control_socket_answers_while_the_first_tailscale_check_is_still_running() {
        let setup = Setup::new();
        setup.flag("hang", true);
        let mut child = setup.command().spawn().expect("spawn paddock-remote");
        let started = Instant::now();
        let end = started + Duration::from_secs(3);
        let mut answered = false;
        while !answered && Instant::now() < end {
            let endpoint = setup.home.path().join(".paddock/native/run/remote.sock").to_string_lossy().into_owned();
            if let Ok(mut stream) = connect_verified(&endpoint) {
                let _ = Frame::new(kind::STATUS, Vec::new()).write_to(&mut stream);
                answered = Frame::read_from(&mut stream).is_ok_and(|reply| reply.kind == kind::STATUS_REPLY);
            }
            if !answered {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        let elapsed = started.elapsed();
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            answered && elapsed < Duration::from_secs(3),
            "control socket answered after {elapsed:?} (answered={answered})"
        );
    }
}
