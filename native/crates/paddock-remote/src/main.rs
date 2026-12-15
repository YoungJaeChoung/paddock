//! 원격 게이트웨이 실행 파일.
//!
//! 실행 모드:
//! - **Tailscale 자동 모드**(기본): `--host`·`--login` 없이 실행한다. `--https-port <포트>`(기본 8443)로 `tailscale serve`를 열고 30초마다 상태를 다시 본다.
//! - **수동 모드**(개발·시험): `--host <이름:포트>`와 `--login <로그인>`을 둘 다 넘기면 `tailscale`을 부르지 않고 그 값으로 게이트를 연다.
//! - **항목 거두기 모드**: `--release-serve` 하나만 넘긴다. 소유 기록(`serve-owner.json`)이 있을 때만 그 `tailscale serve` 항목을 거두고 끝낸다
//!   (게이트웨이가 비정상 종료했거나 거두기에 실패해 항목이 남은 경우를 앱 시작·제거 프로그램이 정리하는 데 쓴다). 기록이 없으면 아무 명령도 실행하지 않는다.
//! - `--port <포트>`: 127.0.0.1에서 들을 포트. 없으면 운영체제가 빈 포트를 고르고, 고른 포트는 시작할 때 표준 출력 한 줄과 제어 소켓의 상태로 알린다.
//!
//! 같은 사용자의 게이트웨이는 하나만 뜬다(`remote.lock`). 데몬에 붙어 있는 동안만 살고, 데몬 연결이 끊기면 `tailscale serve` 항목을 거두고 끝난다.
use std::io::Write;
use std::process::ExitCode;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use paddock_protocol::daemon_info::{ensure_private_dir, native_dir};
use paddock_protocol::daemon_lock::DaemonLock;
use paddock_protocol::endpoint::{create_listener, remote_control_endpoint_name};
use paddock_protocol::fingerprint::fingerprint_of;
use paddock_protocol::remote_control::{TailscaleState, serve_owner_path};
use paddock_remote::devices::Devices;
use paddock_remote::gate::GateConfig;
use paddock_remote::gateway::{Gateway, StopReason};
use paddock_remote::log::{self, Event};
use paddock_remote::tailscale::{DEFAULT_HTTPS_PORT, TailscaleManager, release_recorded_serve};
use paddock_remote::{control, daemon_link, http};

/// Tailscale 상태 자동 재확인 주기.
const TAILSCALE_POLL_INTERVAL: Duration = Duration::from_secs(30);

/// 실행 모드.
#[derive(Debug, PartialEq, Eq)]
enum Mode {
    /// `--host`·`--login`을 직접 넘긴 수동 모드.
    Manual { host: String, login: String },
    /// `tailscale status`와 `tailscale serve`를 자동으로 다루는 모드.
    Tailscale,
    /// 소유 기록이 가리키는 `tailscale serve` 항목만 거두고 끝내는 모드.
    ReleaseServe,
}

/// 실행 인자.
#[derive(Debug, PartialEq, Eq)]
struct Args {
    mode: Mode,
    port: u16,
    https_port: u16,
}

/// 실행 인자를 읽는다. 모르는 인자·빠진 값·반쪽짜리 수동 인자는 오류 문장이다.
///
/// Examples
/// --------
/// | 인자                                      | 결과                               |
/// |-------------------------------------------|------------------------------------|
/// | (없음)                                    | `Ok`, Tailscale 모드, 8443         |
/// | `--https-port 9443`                       | `Ok`, Tailscale 모드, 9443         |
/// | `--host h:1 --login a@b`                  | `Ok`, 수동 모드, 포트 0            |
/// | `--host h:1 --login a@b --port 9000`      | `Ok`, 수동 모드, 포트 9000         |
/// | `--release-serve`                         | `Ok`, 항목 거두기 모드             |
/// | `--release-serve --port 9000`             | `Err`(다른 인자와 함께 못 씀)      |
/// | `--host h:1`                              | `Err`(login 누락)                  |
/// | `--bogus`                                 | `Err`(모르는 인자)                 |
fn parse_args(args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut host: Option<String> = None;
    let mut login: Option<String> = None;
    let mut port = 0u16;
    let mut https_port = DEFAULT_HTTPS_PORT;
    let mut args = args;
    let mut result = Ok(());
    let mut release_serve = false;
    let mut n_arguments = 0usize;
    while let Some(arg) = args.next() {
        if result.is_err() {
            break;
        }
        n_arguments += 1;
        let value =
            |name: &str, args: &mut dyn Iterator<Item = String>| args.next().ok_or(format!("{name} needs a value"));
        result = match arg.as_str() {
            "--release-serve" => {
                release_serve = true;
                Ok(())
            }
            "--host" => value("--host", &mut args).map(|text| host = Some(text)),
            "--login" => value("--login", &mut args).map(|text| login = Some(text)),
            "--port" => value("--port", &mut args)
                .and_then(|text| text.parse::<u16>().map_err(|_| format!("--port is not a port number: {text}")))
                .map(|number| port = number),
            "--https-port" => value("--https-port", &mut args)
                .and_then(|text| {
                    text.parse::<u16>()
                        .ok()
                        .filter(|p| *p > 0)
                        .ok_or_else(|| format!("--https-port is not a valid port number: {text}"))
                })
                .map(|number| https_port = number),
            other => Err(format!("unknown argument: {other}")),
        };
    }
    result?;
    if release_serve && n_arguments > 1 {
        return Err("--release-serve cannot be combined with other arguments".to_string());
    }
    match (host, login) {
        (None, None) if release_serve => Ok(Args { mode: Mode::ReleaseServe, port, https_port }),
        (None, None) => Ok(Args { mode: Mode::Tailscale, port, https_port }),
        (Some(host), Some(login)) if !host.is_empty() && !login.is_empty() => {
            Ok(Args { mode: Mode::Manual { host, login }, port, https_port })
        }
        (Some(host), _) if host.is_empty() => Err("--host must not be empty".to_string()),
        (_, Some(login)) if login.is_empty() => Err("--login must not be empty".to_string()),
        (Some(_), None) => Err("--login is required when --host is set".to_string()),
        (None, Some(_)) => Err("--host is required when --login is set".to_string()),
        _ => unreachable!(),
    }
}

fn main() -> ExitCode {
    match parse_args(std::env::args().skip(1)) {
        Err(message) => {
            eprintln!("paddock-remote: {message}");
            ExitCode::from(2)
        }
        Ok(Args { mode: Mode::ReleaseServe, .. }) => match release_serve() {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::from(1),
            Err(error) => {
                eprintln!("paddock-remote: {error}");
                ExitCode::from(2)
            }
        },
        Ok(args) => match run(&args) {
            Ok(reason) => {
                log::write(&Event::Stopped { reason: reason.name() });
                ExitCode::SUCCESS
            }
            Err(error) => {
                log::write(&Event::Stopped { reason: &format!("could not start: {error}") });
                eprintln!("paddock-remote: {error}");
                ExitCode::from(2)
            }
        },
    }
}

/// 소유 기록이 가리키는 `tailscale serve` 항목을 거둔다. 기록이 없으면 아무것도 실행하지 않는다.
///
/// 게이트웨이가 떠 있으면(`remote.lock`을 쥐고 있으면) 그 게이트웨이가 끝날 때 거두므로 건드리지 않는다.
/// 거뒀거나 거둘 것이 없으면 `true`, 거두지 못해 기록이 남았으면 `false`다.
fn release_serve() -> Result<bool, Box<dyn std::error::Error>> {
    let record = serve_owner_path();
    let released = if record.exists() {
        ensure_private_dir(&native_dir())?;
        match DaemonLock::try_acquire_named("remote.lock")? {
            Some(_lock) => release_recorded_serve(&record, None),
            None => true,
        }
    } else {
        true
    };
    Ok(released)
}

/// 게이트웨이를 띄우고 끝날 이유가 생길 때까지 기다린다. 시작에 실패하면 그 오류를 돌려준다.
fn run(args: &Args) -> Result<StopReason, Box<dyn std::error::Error>> {
    ensure_private_dir(&native_dir())?;
    let _lock = DaemonLock::try_acquire_named("remote.lock")?.ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::AddrInUse, "another remote gateway is already running")
    })?;
    let link = daemon_link::connect()?;
    log::write(&Event::DaemonLinked { daemon_pid: link.info.pid, compatible: link.compatible });

    let now = Gateway::now_secs();
    let devices = Devices::open(native_dir().join("remote").join("devices.json"), now)?;
    let listener = http::bind_loopback(args.port)?;
    let port = listener.local_addr()?.port();
    let control_endpoint = remote_control_endpoint_name()?;
    let control_listener = create_listener(&control_endpoint)?;
    let binary_fingerprint = std::env::current_exe().ok().and_then(|path| fingerprint_of(&path).ok());

    let (stop_tx, stop_rx) = mpsc::channel();
    let (config, initial_state, initial_url, tailscale_manager) = match &args.mode {
        Mode::Manual { host, login } => (
            GateConfig { expected_host: host.clone(), expected_login: login.clone() },
            TailscaleState::Manual,
            Some(format!("https://{host}")),
            None,
        ),
        Mode::ReleaseServe => unreachable!("main handles --release-serve before starting a gateway"),
        Mode::Tailscale => {
            // 첫 상태 확인은 제어 소켓을 연 뒤에 한다(아래). `tailscale`이 느려도 앱이 게이트웨이를 멈출 수 있게, 그때까지는 모든 요청을 거부하는 빈 설정이다.
            (
                GateConfig { expected_host: String::new(), expected_login: String::new() },
                TailscaleState::Stopped,
                None,
                Some(Arc::new(Mutex::new(TailscaleManager::new(args.https_port, port)))),
            )
        }
    };

    let gateway = Arc::new(Gateway::new(
        config,
        initial_state,
        initial_url,
        tailscale_manager.clone(),
        devices,
        port,
        args.https_port,
        link.info.pid,
        link.compatible,
        binary_fingerprint,
        stop_tx.clone(),
    ));

    let http_gateway = gateway.clone();
    std::thread::spawn(move || http::serve(listener, http_gateway));
    let control_gateway = gateway.clone();
    std::thread::spawn(move || control::serve(control_listener, control_gateway));
    std::thread::spawn(move || {
        daemon_link::wait_until_closed(link.stream);
        let _ = stop_tx.send(StopReason::DaemonLost);
    });

    // Tailscale 자동 모드에서는 첫 상태 확인 뒤, 30초마다 다시 확인해 꺼짐·재켜짐에 따라간다.
    if tailscale_manager.is_some() {
        gateway.refresh_tailscale();
        let poll_gateway = gateway.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(TAILSCALE_POLL_INTERVAL);
                poll_gateway.refresh_tailscale();
            }
        });
    }

    let snap = gateway.gate_config();
    log::write(&Event::Started { port, host: &snap.expected_host, login: &snap.expected_login });
    let _ = writeln!(std::io::stdout(), "paddock-remote listening on 127.0.0.1:{port}");
    let reason = stop_rx.recv().unwrap_or(StopReason::DaemonLost);

    // 우리가 연 tailscale serve 항목을 정리한다.
    if let Some(manager) = tailscale_manager {
        manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).teardown();
    }

    // Unix의 제어 소켓은 파일이라 직접 지운다. Windows의 파이프는 프로세스가 끝나면 사라진다.
    #[cfg(unix)]
    let _ = std::fs::remove_file(&control_endpoint);
    Ok(reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args, String> {
        parse_args(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn test_parse_args() {
        assert_eq!(parse(&[]).unwrap(), Args { mode: Mode::Tailscale, port: 0, https_port: DEFAULT_HTTPS_PORT });
        assert_eq!(
            parse(&["--https-port", "9443"]).unwrap(),
            Args { mode: Mode::Tailscale, port: 0, https_port: 9443 }
        );
        assert_eq!(
            parse(&["--host", "h:1", "--login", "a@b"]).unwrap(),
            Args { mode: Mode::Manual { host: "h:1".into(), login: "a@b".into() }, port: 0, https_port: 8443 }
        );
        assert_eq!(parse(&["--host", "h:1", "--login", "a@b", "--port", "9000"]).unwrap().port, 9000);
        assert!(parse(&["--host", "h:1"]).unwrap_err().contains("--login"));
        assert!(parse(&["--login", "a@b"]).unwrap_err().contains("--host"));
        assert!(parse(&["--bogus"]).unwrap_err().contains("unknown"));
        assert!(parse(&["--host"]).unwrap_err().contains("needs a value"));
        assert!(parse(&["--host", "h", "--login", "a", "--port", "70000"]).is_err());
        assert!(parse(&["--https-port", "0"]).is_err());
        assert!(parse(&["--host", "", "--login", "a"]).is_err());
        assert_eq!(parse(&["--release-serve"]).unwrap().mode, Mode::ReleaseServe);
        assert!(parse(&["--release-serve", "--port", "9000"]).unwrap_err().contains("--release-serve"));
        assert!(parse(&["--port", "9000", "--release-serve"]).is_err());
    }
}
