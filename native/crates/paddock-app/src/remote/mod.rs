//! 폰 원격(Tailscale) 관리 모듈: 제어 소켓 클라이언트, 순수 상태 모델, QR 인코더, 중앙 다이얼로그.
pub mod client;
#[cfg(feature = "gui")]
pub mod dialog;
pub mod model;
pub mod qr;
#[cfg(feature = "gui")]
pub mod window;

use model::RemoteModel;

/// `WorkWindow`가 쥐는 원격 기능 상태.
#[derive(Clone, Debug)]
pub struct RemotePanel {
    pub model: RemoteModel,
}

impl RemotePanel {
    pub fn new(
        enabled: bool,
        https_port: u16,
    ) -> Self {
        Self { model: RemoteModel::new(enabled, https_port) }
    }
}
