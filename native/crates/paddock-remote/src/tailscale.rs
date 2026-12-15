//! Tailscale 연동: CLI 찾기, `status --json` 판정, `tailscale serve` 열기·충돌 검사·거두기.
//!
//! macOS(Apple Silicon·Intel 공통), Windows, Linux(WSL 포함)에서 모두 같은 규칙으로 동작한다.
//! 외부 프로세스를 부르지 않는 판정 로직(`evaluate_status_json`, `check_serve_conflict`)은 순수 함수로 분리해 표 시험으로 덮는다.
//! `tailscale serve reset`은 사용자의 다른 serve 항목을 지우므로 절대 쓰지 않고, 우리가 연 포트만 `--https=<포트> off`로 거둔다.
//!
//! 우리가 연 항목은 소유 기록(`serve-owner.json`)이 가리킨다. 기록이 있는 동안에는 Tailscale 상태와 상관없이 거두기를 시도하고,
//! 거두지 못하면 기록을 남겨 다음 기회(다음 게이트웨이 종료, 앱 시작, 제거)에 다시 시도한다. 기록이 없으면 어떤 항목도 건드리지 않는다.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use paddock_protocol::daemon_info::ensure_private_dir;
use paddock_protocol::remote_control::{TailscaleState, serve_owner_path};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 기본 `tailscale serve` HTTPS 포트(443을 다른 서비스와 다투지 않게 8443을 쓴다).
pub const DEFAULT_HTTPS_PORT: u16 = 8443;

/// `tailscale` 명령의 시간 제한.
pub struct CliLimits;

impl CliLimits {
    /// 상태 읽기·항목 확인·거두기처럼 바로 끝나야 하는 명령. 넘으면 명령을 끝내고 실패로 본다.
    pub const QUICK: Duration = Duration::from_secs(5);
    /// 항목 열기(`serve --bg`). 처음에는 HTTPS 인증서를 받느라 오래 걸릴 수 있다.
    pub const OPEN_SERVE: Duration = Duration::from_secs(30);
}

/// `tailscale status --json`에서 뽑은 정상 상태 정보.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TailscaleIdentity {
    /// 끝의 점(`.`)을 뺀 이 기기의 테일넷 DNS 이름(예: `my-pc.tail1234.ts.net`).
    pub dns_name: String,
    /// 이 기기의 Tailscale 로그인 이름(예: `me@example.com`).
    pub login: String,
}

/// `tailscale status --json` 판정 결과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusEvaluation {
    Ready(TailscaleIdentity),
    NotReady(TailscaleState),
}

/// `tailscale serve status --json` 충돌 검사 결과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServeSlot {
    /// 비어 있어 새 항목을 열 수 있다.
    Available,
    /// 지금 우리 로컬 포트로 이미 열려 있다.
    AlreadyOurs,
    /// 직전 실행에서 우리가 열어 두고 비정상 종료해 남은 이전 로컬 포트 항목이다(바꿔 열어도 안전하다).
    StaleOurs,
    /// 남의 serve 항목이 쓰고 있어 덮어쓰면 안 된다.
    PortInUse,
    /// 같은 포트에 Funnel(공개 노출)이 걸려 있어 열면 안 된다.
    FunnelConflict,
}

/// 우리가 마지막으로 연 serve 항목의 소유 기록(`~/.paddock/native/remote/serve-owner.json`).
/// 비정상 종료 뒤 재시작했을 때 남의 serve 항목은 건드리지 않으면서 우리가 남긴 옛 포트 항목만 정리하는 데 쓴다.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServeOwner {
    pub https_port: u16,
    pub local_port: u16,
}

/// 이 컴퓨터에서 실행할 `tailscale` CLI 경로를 찾는다.
///
/// macOS(Apple Silicon `/opt/homebrew/bin`·Intel `/usr/local/bin`·App Store/Standalone `.app`),
/// Windows(`Program Files\Tailscale\tailscale.exe`), Linux·WSL(`PATH` 및 표준 위치)을 순서대로 살핀다.
pub fn find_cli() -> Option<PathBuf> {
    let candidates = platform_candidates();
    for path in candidates {
        if path.is_file() {
            return Some(path);
        }
    }
    find_in_path()
}

fn platform_candidates() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        vec![
            PathBuf::from("/usr/local/bin/tailscale"),
            PathBuf::from("/opt/homebrew/bin/tailscale"),
            PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale"),
        ]
    }
    #[cfg(windows)]
    {
        let mut paths = Vec::new();
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            paths.push(PathBuf::from(pf).join("Tailscale").join("tailscale.exe"));
        }
        if let Some(pf86) = std::env::var_os("ProgramFiles(x86)") {
            paths.push(PathBuf::from(pf86).join("Tailscale").join("tailscale.exe"));
        }
        paths.push(PathBuf::from(r"C:\Program Files\Tailscale\tailscale.exe"));
        paths
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut paths = vec![
            PathBuf::from("/usr/bin/tailscale"),
            PathBuf::from("/usr/local/bin/tailscale"),
            PathBuf::from("/snap/bin/tailscale"),
        ];
        // WSL 환경에서는 Windows 쪽에 깔린 Tailscale CLI도 쓸 수 있다(리눅스 네이티브가 없을 때의 보조).
        if Path::new("/proc/sys/fs/binfmt_misc/WSLInterop").exists() || std::env::var_os("WSL_DISTRO_NAME").is_some() {
            paths.push(PathBuf::from("/mnt/c/Program Files/Tailscale/tailscale.exe"));
        }
        paths
    }
}

fn find_in_path() -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let names: &[&str] = if cfg!(windows) { &["tailscale.exe", "tailscale"] } else { &["tailscale"] };
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// `tailscale status --json` 출력을 읽어 연동 준비 상태를 판정한다.
///
/// Examples
/// --------
/// | BackendState | DNSName · Login · CertDomains | 결과 |
/// |---|---|---|
/// | `Stopped` / `NoState` | — | `NotReady(Stopped)` |
/// | `NeedsLogin` / `NeedsMachineAuth` | — | `NotReady(NeedsLogin)` |
/// | `Running` | CertDomains 비어 있음 | `NotReady(NeedsHttps)` |
/// | `Running` | 모두 있음 | `Ready(TailscaleIdentity)` |
pub fn evaluate_status_json(raw: &str) -> StatusEvaluation {
    let Ok(root) = serde_json::from_str::<Value>(raw) else {
        return StatusEvaluation::NotReady(TailscaleState::Stopped);
    };
    let backend = root.get("BackendState").and_then(Value::as_str).unwrap_or("");
    match backend {
        "NeedsLogin" | "NeedsMachineAuth" => return StatusEvaluation::NotReady(TailscaleState::NeedsLogin),
        "Stopped" | "NoState" | "Starting" | "" => return StatusEvaluation::NotReady(TailscaleState::Stopped),
        "Running" => {}
        _ => return StatusEvaluation::NotReady(TailscaleState::Stopped),
    }

    let Some(self_node) = root.get("Self") else {
        return StatusEvaluation::NotReady(TailscaleState::Stopped);
    };
    let raw_dns = self_node.get("DNSName").and_then(Value::as_str).unwrap_or("");
    let dns_name = raw_dns.trim_end_matches('.').to_string();
    if dns_name.is_empty() {
        return StatusEvaluation::NotReady(TailscaleState::NeedsHttps);
    }

    // MagicDNS·HTTPS 인증서 활성화 확인: `CertDomains`에 이 기기 DNS 이름이 있어야 `tailscale serve`가 HTTPS 인증서를 발급한다.
    let cert_domains: Vec<&str> = root
        .get("CertDomains")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).map(|s| s.trim_end_matches('.')).collect())
        .unwrap_or_default();
    if !cert_domains.iter().any(|domain| domain.eq_ignore_ascii_case(&dns_name)) {
        return StatusEvaluation::NotReady(TailscaleState::NeedsHttps);
    }

    // 로그인 이름: `Self.UserID`로 `User` 맵에서 `LoginName`을 찾는다.
    let login = extract_login(&root, self_node);
    if login.is_empty() {
        return StatusEvaluation::NotReady(TailscaleState::NeedsLogin);
    }

    StatusEvaluation::Ready(TailscaleIdentity { dns_name, login })
}

fn extract_login(
    root: &Value,
    self_node: &Value,
) -> String {
    let user_id_key = match self_node.get("UserID") {
        Some(Value::Number(num)) => Some(num.to_string()),
        Some(Value::String(text)) => Some(text.clone()),
        _ => None,
    };
    let Some(user_id_key) = user_id_key else {
        return String::new();
    };
    root.get("User")
        .and_then(Value::as_object)
        .and_then(|users| users.get(&user_id_key))
        .and_then(|user| user.get("LoginName"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// `tailscale serve status --json` 출력을 보고 `(dns_name, https_port)` 자리가 비었는지·우리 것인지·남의 것인지 가린다.
pub fn check_serve_conflict(
    raw: &str,
    dns_name: &str,
    https_port: u16,
    local_port: u16,
    previous_owner: Option<&ServeOwner>,
) -> ServeSlot {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "{}" || trimmed == "null" {
        return ServeSlot::Available;
    }
    let Ok(root) = serde_json::from_str::<Value>(trimmed) else {
        return ServeSlot::Available;
    };
    let host_port = format!("{dns_name}:{https_port}");

    // 1. Funnel 확인: 같은 포트에 공개 인터넷 노출(Funnel)이 걸려 있으면 절대 열지 않는다.
    if let Some(funnels) = root.get("AllowFunnel").and_then(Value::as_object)
        && funnels.iter().any(|(key, val)| key.eq_ignore_ascii_case(&host_port) && val.as_bool() == Some(true))
    {
        return ServeSlot::FunnelConflict;
    }

    // 2. TCP 포워딩이 같은 포트를 점유하고 있는지도 확인한다.
    if let Some(tcp) = root.get("TCP").and_then(Value::as_object) {
        let port_key = https_port.to_string();
        if let Some(entry) = tcp.get(&port_key) {
            // `HTTPS: true`만 있고 Web 핸들러가 있는 경우는 정상 HTTPS serve 항목이다. `TCPForward`가 있으면 남의 항목이다.
            if entry.get("TCPForward").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
                return ServeSlot::PortInUse;
            }
        }
    }

    // 3. Web 핸들러 확인: 같은 `<dns>:<https_port>`에 걸린 프록시 대상이 우리 루프백 포트인지 확인한다.
    let Some(web) = root.get("Web").and_then(Value::as_object) else {
        return ServeSlot::Available;
    };
    let Some((_, entry)) = web.iter().find(|(key, _)| key.eq_ignore_ascii_case(&host_port)) else {
        return ServeSlot::Available;
    };
    let Some(handlers) = entry.get("Handlers").and_then(Value::as_object) else {
        return ServeSlot::Available;
    };
    if handlers.is_empty() {
        return ServeSlot::Available;
    }

    let expected_proxy = format!("http://127.0.0.1:{local_port}");
    let previous_proxy = previous_owner
        .filter(|owner| owner.https_port == https_port)
        .map(|owner| format!("http://127.0.0.1:{}", owner.local_port));

    if handlers.len() == 1
        && let Some(proxy) = handlers.get("/").and_then(|h| h.get("Proxy")).and_then(Value::as_str)
    {
        let normalized = proxy.trim_end_matches('/');
        if normalized == expected_proxy {
            return ServeSlot::AlreadyOurs;
        }
        if previous_proxy.as_deref() == Some(normalized) {
            return ServeSlot::StaleOurs;
        }
    }

    ServeSlot::PortInUse
}

/// `tailscale` 실행과 `serve` 수명을 관리하는 제어기.
pub struct TailscaleManager {
    https_port: u16,
    local_port: u16,
    owner_path: PathBuf,
    active_cli: Option<PathBuf>,
}

/// 한 번 점검하고 필요하면 `serve`를 연 결과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcileOutcome {
    pub state: TailscaleState,
    pub host: String,
    pub login: String,
    pub url: Option<String>,
}

impl TailscaleManager {
    pub fn new(
        https_port: u16,
        local_port: u16,
    ) -> Self {
        Self { https_port, local_port, owner_path: serve_owner_path(), active_cli: None }
    }

    /// Tailscale 상태를 다시 읽고, 준비됐으면 `tailscale serve`를 열고, 꺼졌으면 거둔다.
    pub fn reconcile(&mut self) -> ReconcileOutcome {
        let Some(cli) = find_cli() else {
            return ReconcileOutcome {
                state: TailscaleState::NotInstalled,
                host: String::new(),
                login: String::new(),
                url: None,
            };
        };

        let status_json = match run_cli(&cli, &["status", "--json"], CliLimits::QUICK) {
            Ok(out) => out,
            Err(_) => {
                return ReconcileOutcome {
                    state: TailscaleState::Stopped,
                    host: String::new(),
                    login: String::new(),
                    url: None,
                };
            }
        };

        let identity = match evaluate_status_json(&status_json) {
            StatusEvaluation::Ready(id) => id,
            StatusEvaluation::NotReady(state) => {
                return ReconcileOutcome { state, host: String::new(), login: String::new(), url: None };
            }
        };

        let host = format!("{}:{}", identity.dns_name, self.https_port);
        let serve_json = run_cli(&cli, &["serve", "status", "--json"], CliLimits::QUICK).unwrap_or_default();
        let prev_owner = self.read_owner();
        let slot = check_serve_conflict(
            &serve_json,
            &identity.dns_name,
            self.https_port,
            self.local_port,
            prev_owner.as_ref(),
        );

        match slot {
            ServeSlot::FunnelConflict => ReconcileOutcome {
                state: TailscaleState::FunnelConflict { port: self.https_port },
                host: String::new(),
                login: identity.login,
                url: None,
            },
            ServeSlot::PortInUse => ReconcileOutcome {
                state: TailscaleState::PortInUse { port: self.https_port },
                host: String::new(),
                login: identity.login,
                url: None,
            },
            ServeSlot::AlreadyOurs => {
                self.active_cli = Some(cli);
                self.write_owner();
                ReconcileOutcome {
                    state: TailscaleState::Ready,
                    url: Some(format!("https://{host}")),
                    host,
                    login: identity.login,
                }
            }
            ServeSlot::Available | ServeSlot::StaleOurs => {
                let https_arg = format!("--https={}", self.https_port);
                let target = format!("http://127.0.0.1:{}", self.local_port);
                match run_cli(&cli, &["serve", "--bg", &https_arg, &target], CliLimits::OPEN_SERVE) {
                    Ok(_) => {
                        self.active_cli = Some(cli);
                        self.write_owner();
                        ReconcileOutcome {
                            state: TailscaleState::Ready,
                            url: Some(format!("https://{host}")),
                            host,
                            login: identity.login,
                        }
                    }
                    Err(message) => {
                        // 시간 초과처럼 실패로 끝났어도 항목이 실제로 열렸을 수 있다. 다시 읽어 우리 것이면 기록하고 준비된 것으로 본다.
                        let opened = run_cli(&cli, &["serve", "status", "--json"], CliLimits::QUICK).is_ok_and(|raw| {
                            check_serve_conflict(
                                &raw,
                                &identity.dns_name,
                                self.https_port,
                                self.local_port,
                                prev_owner.as_ref(),
                            ) == ServeSlot::AlreadyOurs
                        });
                        if opened {
                            self.active_cli = Some(cli);
                            self.write_owner();
                            ReconcileOutcome {
                                state: TailscaleState::Ready,
                                url: Some(format!("https://{host}")),
                                host,
                                login: identity.login,
                            }
                        } else {
                            ReconcileOutcome {
                                state: TailscaleState::ServeError { message },
                                host: String::new(),
                                login: identity.login,
                                url: None,
                            }
                        }
                    }
                }
            }
        }
    }

    /// 소유 기록이 가리키는 `tailscale serve` 항목만 거둔다(`reset`은 쓰지 않는다). 기록이 없으면 아무것도 하지 않는다.
    ///
    /// Tailscale이 꺼져 있어도 시도하고, 거두지 못하면 기록을 남겨 다음에 다시 시도하게 한다.
    pub fn teardown(&mut self) {
        let _ = release_recorded_serve(&self.owner_path, self.active_cli.as_deref());
    }

    fn read_owner(&self) -> Option<ServeOwner> {
        let text = std::fs::read_to_string(&self.owner_path).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn write_owner(&self) {
        if let Some(parent) = self.owner_path.parent() {
            let _ = ensure_private_dir(parent);
        }
        if let Ok(text) =
            serde_json::to_string(&ServeOwner { https_port: self.https_port, local_port: self.local_port })
        {
            let _ = std::fs::write(&self.owner_path, text);
        }
    }
}

impl Drop for TailscaleManager {
    fn drop(&mut self) {
        self.teardown();
    }
}

/// 소유 기록이 가리키는 `serve` 항목을 거두고, 거뒀거나 더는 우리 것이 아니면 기록을 지운다.
///
/// 기록이 없거나 읽을 수 없으면 거둘 것이 없어 `true`다(읽을 수 없는 기록은 지운다). 거두기에 실패하거나 `tailscale`을 못 찾으면
/// 기록을 그대로 두고 `false`를 돌려준다. `cli`가 `None`이면 `find_cli`로 찾는다.
///
/// Examples
/// --------
/// | 기록 | Tailscale 상태 | 그 포트의 항목 | 동작 | 결과 | 기록 |
/// |---|---|---|---|---|---|
/// | 없음 | — | — | 명령 실행 없음 | `true` | — |
/// | 있음 | 무관 | 기록의 로컬 포트를 가리킴 | `off` | 성공이면 `true` | 성공이면 지움 |
/// | 있음 | 무관 | 비어 있거나 다른 대상 | `off` 안 함(남의 항목) | `true` | 지움 |
/// | 있음 | 무관 | 대상을 읽지 못함 | `off` 안 함 | `false` | 남김 |
/// | 있음 | — | `off` 실패·CLI 없음 | — | `false` | 남김 |
pub fn release_recorded_serve(
    owner_path: &Path,
    cli: Option<&Path>,
) -> bool {
    match std::fs::read_to_string(owner_path) {
        Err(_) => true,
        Ok(text) => match serde_json::from_str::<ServeOwner>(&text) {
            Err(_) => {
                let _ = std::fs::remove_file(owner_path);
                true
            }
            Ok(owner) => {
                let found = cli.map(Path::to_path_buf).or_else(find_cli);
                let released = found.as_deref().is_some_and(|cli| retract_if_ours(cli, &owner));
                if released {
                    let _ = std::fs::remove_file(owner_path);
                }
                released
            }
        },
    }
}

/// 그 포트의 항목이 기록의 로컬 포트를 가리키는 것으로 확인될 때만 `off`로 거둔다.
///
/// 먼저 `serve status --json`으로 대상을 읽는다(Tailscale 상태와 무관). 우리 것이면 `off`, 비어 있거나 남의 것이면 건드리지 않고
/// `true`다. 대상을 읽지 못하면 남의 설정을 지울 수 있으므로 `off`도 하지 않고 `false`를 돌려줘 기록을 남긴다.
fn retract_if_ours(
    cli: &Path,
    owner: &ServeOwner,
) -> bool {
    match run_cli(cli, &["serve", "status", "--json"], CliLimits::QUICK) {
        Err(_) => false,
        Ok(raw) => {
            // 항목의 키(`<기기 이름>:<포트>`)에서 기기 이름을 얻는다. 항목이 없으면 빈 이름으로 Funnel·TCP 충돌만 본다.
            let suffix = format!(":{}", owner.https_port);
            let dns_name = serde_json::from_str::<Value>(raw.trim())
                .ok()
                .and_then(|root| {
                    root.get("Web").and_then(Value::as_object).and_then(|web| {
                        web.keys().find_map(|key| key.strip_suffix(suffix.as_str()).map(str::to_string))
                    })
                })
                .unwrap_or_default();
            let slot = check_serve_conflict(&raw, &dns_name, owner.https_port, owner.local_port, Some(owner));
            if matches!(slot, ServeSlot::AlreadyOurs | ServeSlot::StaleOurs) {
                let https_arg = format!("--https={}", owner.https_port);
                run_cli(cli, &["serve", &https_arg, "off"], CliLimits::QUICK).is_ok()
            } else {
                true
            }
        }
    }
}

/// CLI를 콘솔 창 없이 실행해 표준 출력을 돌려준다. `timeout` 안에 안 끝나면 그 프로세스를 끝내고 실패로 돌려준다.
fn run_cli(
    cli: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<String, String> {
    let mut cmd = Command::new(cli);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|error| format!("failed to run tailscale: {error}"))?;
    // 출력 파이프가 차서 명령이 막히지 않도록 읽는 스레드를 따로 둔다.
    let stdout_reader = read_to_string_in_thread(child.stdout.take());
    let stderr_reader = read_to_string_in_thread(child.stderr.take());

    let deadline = Instant::now() + timeout;
    let waited = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("tailscale did not answer within {} seconds", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(error) => break Err(format!("failed to wait for tailscale: {error}")),
        }
    };

    match waited {
        Err(message) => Err(message),
        Ok(status) => {
            let stdout = stdout_reader.join().unwrap_or_default();
            let stderr = stderr_reader.join().unwrap_or_default();
            if status.success() {
                Ok(stdout)
            } else {
                let detail =
                    if !stderr.trim().is_empty() { stderr.trim().to_string() } else { stdout.trim().to_string() };
                Err(if detail.is_empty() { format!("tailscale exited with {status}") } else { detail })
            }
        }
    }
}

/// 파이프를 끝까지 읽어 글로 돌려주는 스레드를 띄운다.
fn read_to_string_in_thread<R: Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_running_json(
        dns: &str,
        login: &str,
        cert_domains: &[&str],
    ) -> String {
        serde_json::json!({
            "BackendState": "Running",
            "Self": {
                "DNSName": dns,
                "UserID": 12345
            },
            "CertDomains": cert_domains,
            "User": {
                "12345": {
                    "LoginName": login
                }
            }
        })
        .to_string()
    }

    #[test]
    fn test_evaluate_status_json_table() {
        assert_eq!(
            evaluate_status_json(r#"{"BackendState":"Stopped"}"#),
            StatusEvaluation::NotReady(TailscaleState::Stopped)
        );
        assert_eq!(
            evaluate_status_json(r#"{"BackendState":"NeedsLogin"}"#),
            StatusEvaluation::NotReady(TailscaleState::NeedsLogin)
        );
        assert_eq!(
            evaluate_status_json(r#"{"BackendState":"NeedsMachineAuth"}"#),
            StatusEvaluation::NotReady(TailscaleState::NeedsLogin)
        );
        assert_eq!(evaluate_status_json("not json"), StatusEvaluation::NotReady(TailscaleState::Stopped));

        // Running이지만 CertDomains가 비어 있으면 HTTPS 활성화 필요.
        let no_https = sample_running_json("mac.tail1234.ts.net.", "me@example.com", &[]);
        assert_eq!(evaluate_status_json(&no_https), StatusEvaluation::NotReady(TailscaleState::NeedsHttps));

        // 정상 Running + MagicDNS + HTTPS.
        let ready = sample_running_json("mac.tail1234.ts.net.", "me@example.com", &["mac.tail1234.ts.net"]);
        assert_eq!(
            evaluate_status_json(&ready),
            StatusEvaluation::Ready(TailscaleIdentity {
                dns_name: "mac.tail1234.ts.net".into(),
                login: "me@example.com".into(),
            })
        );
    }

    #[test]
    fn test_check_serve_conflict_protects_other_entries_and_blocks_funnel() {
        let dns = "mac.tail1234.ts.net";
        assert_eq!(check_serve_conflict("{}", dns, 8443, 51000, None), ServeSlot::Available);

        // 우리 포트로 이미 열려 있음.
        let ours = serde_json::json!({
            "Web": {
                "mac.tail1234.ts.net:8443": {
                    "Handlers": { "/": { "Proxy": "http://127.0.0.1:51000" } }
                }
            }
        })
        .to_string();
        assert_eq!(check_serve_conflict(&ours, dns, 8443, 51000, None), ServeSlot::AlreadyOurs);

        // 직전 실행의 우리 옛 포트(비정상 종료 잔여)는 StaleOurs로 재사용 허용.
        let prev = ServeOwner { https_port: 8443, local_port: 49000 };
        let stale = serde_json::json!({
            "Web": {
                "mac.tail1234.ts.net:8443": {
                    "Handlers": { "/": { "Proxy": "http://127.0.0.1:49000" } }
                }
            }
        })
        .to_string();
        assert_eq!(check_serve_conflict(&stale, dns, 8443, 51000, Some(&prev)), ServeSlot::StaleOurs);

        // 남의 serve 항목은 절대 덮어쓰지 않는다.
        let someone_else = serde_json::json!({
            "Web": {
                "mac.tail1234.ts.net:8443": {
                    "Handlers": { "/": { "Proxy": "http://127.0.0.1:3000" } }
                }
            }
        })
        .to_string();
        assert_eq!(check_serve_conflict(&someone_else, dns, 8443, 51000, Some(&prev)), ServeSlot::PortInUse);

        // 같은 포트에 Funnel이 걸려 있으면 차단한다.
        let funnel = serde_json::json!({
            "AllowFunnel": { "mac.tail1234.ts.net:8443": true },
            "Web": {
                "mac.tail1234.ts.net:8443": {
                    "Handlers": { "/": { "Proxy": "http://127.0.0.1:51000" } }
                }
            }
        })
        .to_string();
        assert_eq!(check_serve_conflict(&funnel, dns, 8443, 51000, None), ServeSlot::FunnelConflict);
    }
}
