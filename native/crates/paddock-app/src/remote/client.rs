//! `paddock-remote` 제어 소켓 클라이언트: 상태 조회·Tailscale 재확인·페어링 창 열기·기기 목록·폐기·종료·실행 확보.
use std::io;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use paddock_protocol::endpoint::{connect_verified, remote_control_endpoint_name};
use paddock_protocol::fingerprint::fingerprint_of;
use paddock_protocol::frame::Frame;
use paddock_protocol::remote_control::{
    DeviceInfo, DevicesReply, GatewayStatus, PairingOpened, Revoke, kind, serve_owner_path,
};

use crate::remote_launch::{launch_remote, release_serve, sibling_remote_exe};

/// 제어 요청이 답을 기다리는 시간. 게이트웨이가 멈추면 이 시간 뒤 오류로 돌려받는다.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(4);
/// Tailscale 재확인 요청이 답을 기다리는 시간. 게이트웨이가 `tailscale` 명령을 여러 번 부를 수 있어 더 길다.
const REFRESH_TIMEOUT: Duration = Duration::from_secs(9);

/// 제어 소켓에 요청 하나를 보내고 답 프레임을 받는다.
fn request(
    req_kind: u8,
    payload: Vec<u8>,
) -> io::Result<Frame> {
    request_within(req_kind, payload, REQUEST_TIMEOUT)
}

/// `request`와 같고 답을 기다리는 시간을 정한다.
fn request_within(
    req_kind: u8,
    payload: Vec<u8>,
    timeout: Duration,
) -> io::Result<Frame> {
    let endpoint = remote_control_endpoint_name()?;
    run_within(timeout, move || {
        let mut stream = connect_verified(&endpoint).map_err(|error| io::Error::other(error.to_string()))?;
        Frame::new(req_kind, payload).write_to(&mut stream)?;
        Frame::read_from(&mut stream)
    })
}

/// `job`을 별도 스레드에서 돌려 `timeout` 안에 끝나면 그 결과를, 아니면 `TimedOut` 오류를 돌려준다.
///
/// 소켓 읽기에는 시간 제한을 걸 수 없어, 멈춘 게이트웨이를 기다리다 호출한 스레드가 함께 멈추는 일을 이렇게 막는다.
/// 시간이 지난 `job`은 소켓이 닫히거나 답이 올 때 스스로 끝난다.
fn run_within<T: Send + 'static>(
    timeout: Duration,
    job: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(job());
    });
    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "The remote gateway did not answer in time")),
    }
}

/// 떠 있는 게이트웨이의 현재 상태를 읽는다.
pub fn query_status() -> io::Result<GatewayStatus> {
    let reply = request(kind::STATUS, Vec::new())?;
    match reply.kind {
        kind::STATUS_REPLY => reply.parse_json(),
        kind::ERR => Err(io::Error::other(reply.as_text())),
        other => Err(io::Error::other(format!("Unexpected gateway reply {other}"))),
    }
}

/// 게이트웨이에 Tailscale 상태를 지금 즉시 다시 확인하라고 요청한다.
pub fn refresh_tailscale() -> io::Result<GatewayStatus> {
    let reply = request_within(kind::REFRESH_TAILSCALE, Vec::new(), REFRESH_TIMEOUT)?;
    match reply.kind {
        kind::STATUS_REPLY => reply.parse_json(),
        kind::ERR => Err(io::Error::other(reply.as_text())),
        other => Err(io::Error::other(format!("Unexpected gateway reply {other}"))),
    }
}

/// 5분짜리 1회용 기기 승인 창을 연다.
pub fn open_pairing() -> io::Result<PairingOpened> {
    let reply = request(kind::OPEN_PAIRING, Vec::new())?;
    match reply.kind {
        kind::PAIRING_OPENED => reply.parse_json(),
        kind::ERR => Err(io::Error::other(reply.as_text())),
        other => Err(io::Error::other(format!("Unexpected gateway reply {other}"))),
    }
}

/// 폐기·만료되지 않은 페어링 기기 목록을 읽는다.
pub fn list_devices() -> io::Result<Vec<DeviceInfo>> {
    let reply = request(kind::DEVICES, Vec::new())?;
    match reply.kind {
        kind::DEVICES_REPLY => reply.parse_json::<DevicesReply>().map(|r| r.devices),
        kind::ERR => Err(io::Error::other(reply.as_text())),
        other => Err(io::Error::other(format!("Unexpected gateway reply {other}"))),
    }
}

/// 기기 하나를 폐기한다.
pub fn revoke_device(id: &str) -> io::Result<()> {
    let frame = Frame::json(kind::REVOKE, &Revoke { id: id.to_string() });
    let reply = request(frame.kind, frame.payload)?;
    match reply.kind {
        kind::OK => Ok(()),
        kind::ERR => Err(io::Error::other(reply.as_text())),
        other => Err(io::Error::other(format!("Unexpected gateway reply {other}"))),
    }
}

/// 게이트웨이를 정상 종료한다(게이트웨이가 `tailscale serve` 항목도 함께 거둔다).
pub fn stop_gateway() -> io::Result<()> {
    let reply = request(kind::STOP, Vec::new())?;
    match reply.kind {
        kind::OK => Ok(()),
        kind::ERR => Err(io::Error::other(reply.as_text())),
        other => Err(io::Error::other(format!("Unexpected gateway reply {other}"))),
    }
}

/// 원격을 끈 뒤의 정리: 떠 있는 게이트웨이를 멈추고, `tailscale serve` 항목의 소유 기록이 남아 있으면 그 항목을 거둔다.
///
/// 게이트웨이가 정상 종료하면 스스로 항목을 거두므로, 이 함수가 따로 거두는 것은 게이트웨이가 없는데 기록이 남은 경우
/// (비정상 종료, 거두기 실패)뿐이다. 게이트웨이도 기록도 없으면 프로세스를 하나도 실행하지 않는다.
/// 게이트웨이를 멈추지 못했거나 항목을 거두지 못하면 오류다.
pub fn shut_down_remote() -> io::Result<()> {
    let mut result = Ok(());
    if query_status().is_ok() {
        result = stop_gateway();
        let wait_end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < wait_end && query_status().is_ok() {
            std::thread::sleep(Duration::from_millis(50));
        }
        if result.is_ok() && query_status().is_ok() {
            result = Err(io::Error::new(io::ErrorKind::TimedOut, "The remote gateway did not stop"));
        }
    }
    if result.is_ok() && serve_owner_path().exists() {
        let exe = sibling_remote_exe()?;
        let released = exe.is_file() && release_serve(&exe)?;
        if !released {
            result = Err(io::Error::other("Could not remove the Tailscale serve entry that Paddock opened"));
        }
    }
    result
}

/// 게이트웨이가 떠 있도록 보장한다.
///
/// 이미 떠 있고 실행 파일 지문과 HTTPS 포트가 같으면 그대로 쓰고, 실행 파일이 바뀌었거나 포트가 다르면 멈춘 뒤 다시 띄운다.
pub fn ensure_gateway(https_port: u16) -> io::Result<GatewayStatus> {
    let exe = sibling_remote_exe()?;
    if !exe.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("paddock-remote executable not found beside Paddock ({})", exe.display()),
        ));
    }
    let expected_fp = fingerprint_of(&exe).ok();

    if let Ok(status) = query_status() {
        let same_binary = expected_fp.is_none() || status.binary_fingerprint == expected_fp;
        let same_port = status.https_port == https_port;
        if same_binary && same_port {
            return Ok(status);
        }
        let _ = stop_gateway();
        let wait_end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < wait_end && query_status().is_ok() {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    launch_remote(&exe, https_port)?;
    // 게이트웨이는 제어 소켓을 먼저 열고 tailscale 상태를 읽는다. 첫 답의 상태는 읽는 중이라 잠시 "Stopped"일 수 있고 곧 바뀐다.
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if let Ok(status) = query_status() {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "Timed out waiting for paddock-remote to start"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_run_within_returns_the_result_when_the_job_finishes_in_time() {
        let result = run_within(Duration::from_secs(2), || Ok(7));
        assert_eq!(result.unwrap(), 7);
    }

    #[test]
    fn test_run_within_gives_up_on_a_job_that_never_answers() {
        let started = Instant::now();
        let result: io::Result<u8> = run_within(Duration::from_millis(100), || {
            std::thread::sleep(Duration::from_secs(5));
            Ok(1)
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
