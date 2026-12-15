//! Tailscale 연동: CLI 찾기, `status --json` 판정, `tailscale serve` 열기·충돌 검사·거두기.
//!
//! macOS(Apple Silicon·Intel 공통), Windows, Linux(WSL 포함)에서 모두 같은 규칙으로 동작한다.
//! 외부 프로세스를 부르지 않는 판정 로직(`evaluate_status_json`, `check_serve_conflict`)은 순수 함수로 분리해 표 시험으로 덮는다.
//! `tailscale serve reset`은 사용자의 다른 serve 항목을 지우므로 절대 쓰지 않고, 우리가 연 포트만 `--https=<포트> off`로 거둔다.
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use paddock_protocol::daemon_info::{ensure_private_dir, native_dir};
use paddock_protocol::remote_control::TailscaleState;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 기본 `tailscale serve` HTTPS 포트(443을 다른 서비스와 다투지 않게 8443을 쓴다).
pub const DEFAULT_HTTPS_PORT: u16 = 8443;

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
    owns_serve: bool,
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
        let owner_path = native_dir().join("remote").join("serve-owner.json");
        Self { https_port, local_port, owner_path, active_cli: None, owns_serve: false }
    }

    /// Tailscale 상태를 다시 읽고, 준비됐으면 `tailscale serve`를 열고, 꺼졌으면 거둔다.
    pub fn reconcile(&mut self) -> ReconcileOutcome {
        let Some(cli) = find_cli() else {
            self.owns_serve = false;
            return ReconcileOutcome {
                state: TailscaleState::NotInstalled,
                host: String::new(),
                login: String::new(),
                url: None,
            };
        };

        let status_json = match run_cli(&cli, &["status", "--json"]) {
            Ok(out) => out,
            Err(_) => {
                self.owns_serve = false;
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
                self.owns_serve = false;
                return ReconcileOutcome { state, host: String::new(), login: String::new(), url: None };
            }
        };

        let host = format!("{}:{}", identity.dns_name, self.https_port);
        let serve_json = run_cli(&cli, &["serve", "status", "--json"]).unwrap_or_default();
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
                self.owns_serve = true;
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
                match run_cli(&cli, &["serve", "--bg", &https_arg, &target]) {
                    Ok(_) => {
                        self.active_cli = Some(cli);
                        self.owns_serve = true;
                        self.write_owner();
                        ReconcileOutcome {
                            state: TailscaleState::Ready,
                            url: Some(format!("https://{host}")),
                            host,
                            login: identity.login,
                        }
                    }
                    Err(message) => ReconcileOutcome {
                        state: TailscaleState::ServeError { message },
                        host: String::new(),
                        login: identity.login,
                        url: None,
                    },
                }
            }
        }
    }

    /// 우리가 연 `tailscale serve` 항목만 거둔다(`reset`은 쓰지 않는다).
    pub fn teardown(&mut self) {
        if !self.owns_serve {
            return;
        }
        if let Some(cli) = self.active_cli.as_deref() {
            let https_arg = format!("--https={}", self.https_port);
            let _ = run_cli(cli, &["serve", &https_arg, "off"]);
        }
        self.owns_serve = false;
        let _ = std::fs::remove_file(&self.owner_path);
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

/// CLI를 콘솔 창 없이 실행해 표준 출력을 돌려준다.
fn run_cli(
    cli: &Path,
    args: &[&str],
) -> Result<String, String> {
    let mut cmd = Command::new(cli);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd.output().map_err(|error| format!("failed to run tailscale: {error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        Err(if detail.is_empty() { format!("tailscale exited with {}", output.status) } else { detail })
    }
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
