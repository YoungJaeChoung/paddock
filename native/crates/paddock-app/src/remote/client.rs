//! `paddock-remote` 제어 소켓 클라이언트: 상태 조회·Tailscale 재확인·페어링 창 열기·기기 목록·폐기·종료·실행 확보.
use std::io;
use std::time::{Duration, Instant};

use paddock_protocol::endpoint::{connect_verified, remote_control_endpoint_name};
use paddock_protocol::fingerprint::fingerprint_of;
use paddock_protocol::frame::Frame;
use paddock_protocol::remote_control::{DeviceInfo, DevicesReply, GatewayStatus, PairingOpened, Revoke, kind};

use crate::remote_launch::{launch_remote, sibling_remote_exe};

/// 제어 소켓에 요청 하나를 보내고 답 프레임을 받는다.
fn request(
    req_kind: u8,
    payload: Vec<u8>,
) -> io::Result<Frame> {
    let endpoint = remote_control_endpoint_name()?;
    let mut stream = connect_verified(&endpoint).map_err(|error| io::Error::other(error.to_string()))?;
    Frame::new(req_kind, payload).write_to(&mut stream)?;
    Frame::read_from(&mut stream)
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
    let reply = request(kind::REFRESH_TAILSCALE, Vec::new())?;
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
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(status) = query_status() {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "Timed out waiting for paddock-remote to start"))
}
