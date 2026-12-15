//! 원격 설정 창의 순수 상태 모델: 상태별 안내 문구, 행동 버튼, 페어링 주소, 상태 줄 표시.
use std::time::{Duration, Instant};

use paddock_protocol::remote_control::{DeviceInfo, GatewayStatus, PairingOpened, TailscaleState};

/// Tailscale 안내 URL.
pub const TAILSCALE_DOWNLOAD_URL: &str = "https://tailscale.com/download";
pub const TAILSCALE_DNS_ADMIN_URL: &str = "https://login.tailscale.com/admin/dns";

/// 원격 설정 창이 보여 줄 화면 단계.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    /// 원격이 꺼져 있음(기본값).
    Off,
    /// 게이트웨이를 켜거나 상태를 확인하는 중.
    Starting,
    /// 원격이 켜져 있으나 Tailscale 또는 데몬 준비가 필요함.
    SetupNeeded,
    /// 정상 동작 중(주소·기기 목록·기기 추가).
    Ready,
    /// 5분짜리 QR 페어링 창 표시 중.
    Pairing,
}

/// 설정 필요 화면에서 지금 막힌 딱 한 가지 행동.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupAction {
    pub step_index: usize,
    pub headline: String,
    pub detail: String,
    pub button_label: Option<&'static str>,
    pub open_url: Option<&'static str>,
    pub show_https_notice: bool,
}

/// 원격 설정 창과 상태 줄이 함께 쓰는 모델.
#[derive(Clone, Debug)]
pub struct RemoteModel {
    pub enabled: bool,
    pub https_port: u16,
    pub busy: bool,
    pub status: Option<GatewayStatus>,
    pub devices: Vec<DeviceInfo>,
    pub pairing: Option<ActivePairing>,
    pub error: Option<String>,
    pub copied_notice: Option<String>,
}

/// 지금 열려 있는 QR 페어링 코드.
#[derive(Clone, Debug)]
pub struct ActivePairing {
    pub code: String,
    pub opened_at: Instant,
    pub expires_in_secs: u64,
}

impl ActivePairing {
    pub fn from_opened(
        opened: PairingOpened,
        now: Instant,
    ) -> Self {
        Self { code: opened.code, opened_at: now, expires_in_secs: opened.expires_in_secs }
    }

    pub fn remaining_secs(
        &self,
        now: Instant,
    ) -> u64 {
        let elapsed = now.saturating_duration_since(self.opened_at).as_secs();
        self.expires_in_secs.saturating_sub(elapsed)
    }

    pub fn formatted_remaining(
        &self,
        now: Instant,
    ) -> String {
        let rem = self.remaining_secs(now);
        format!("{}:{:02}", rem / 60, rem % 60)
    }
}

impl RemoteModel {
    pub fn new(
        enabled: bool,
        https_port: u16,
    ) -> Self {
        Self {
            enabled,
            https_port,
            busy: false,
            status: None,
            devices: Vec::new(),
            pairing: None,
            error: None,
            copied_notice: None,
        }
    }

    /// 지금 다이얼로그에 보여 줄 화면 단계.
    pub fn screen(
        &self,
        now: Instant,
    ) -> Screen {
        if !self.enabled {
            return Screen::Off;
        }
        let Some(status) = &self.status else {
            return if self.busy { Screen::Starting } else { Screen::SetupNeeded };
        };
        if !status.daemon_compatible || !status.tailscale_state.is_ready() {
            return Screen::SetupNeeded;
        }
        if self.pairing.as_ref().is_some_and(|p| p.remaining_secs(now) > 0) {
            return Screen::Pairing;
        }
        Screen::Ready
    }

    /// 페어링 QR에 넣을 전체 주소(`https://<host>/#pair=<code>`). 코드가 fragment(`#`) 뒤라 서버 로그·프록시에 닿지 않는다.
    pub fn pairing_url(&self) -> Option<String> {
        let url = self.status.as_ref()?.url.as_deref()?;
        let code = self.pairing.as_ref()?.code.as_str();
        Some(format!("{}/#pair={code}", url.trim_end_matches('/')))
    }

    /// 상태 줄에 띄울 짧은 라벨. 꺼져 있으면 `None`이다.
    pub fn status_bar_label(&self) -> Option<(String, bool)> {
        if !self.enabled {
            return None;
        }
        match &self.status {
            Some(status) if status.daemon_compatible && status.tailscale_state.is_ready() => {
                Some((format!("Remote \u{00b7} {}", status.n_devices), true))
            }
            _ => Some(("Remote \u{00b7} Setup".to_string(), false)),
        }
    }

    /// 자동 점검 상태 문자열(`remote=off|on|needs-tailscale|...`).
    pub fn automation_token(&self) -> String {
        if !self.enabled {
            return "remote=off".to_string();
        }
        match &self.status {
            None => "remote=starting".to_string(),
            Some(status) if !status.daemon_compatible => "remote=restart-terminals".to_string(),
            Some(status) if status.tailscale_state.is_ready() => format!("remote=on({})", status.n_devices),
            Some(status) => format!("remote={}", status.tailscale_state.name()),
        }
    }

    /// SetupNeeded 화면에서 지금 막힌 딱 한 가지 단계와 행동.
    pub fn setup_action(&self) -> SetupAction {
        let Some(status) = &self.status else {
            return SetupAction {
                step_index: 1,
                headline: "Remote gateway could not start".to_string(),
                detail: self.error.clone().unwrap_or_else(|| "Make sure Paddock terminals are running.".to_string()),
                button_label: None,
                open_url: None,
                show_https_notice: false,
            };
        };
        if !status.daemon_compatible {
            return SetupAction {
                step_index: 1,
                headline: "Restart terminals to enable remote".to_string(),
                detail: "Your running terminal daemon is from an older version. Use Quit and Stop All Terminals once, then reopen Paddock.".to_string(),
                button_label: None,
                open_url: None,
                show_https_notice: false,
            };
        }
        match &status.tailscale_state {
            TailscaleState::NotInstalled => SetupAction {
                step_index: 1,
                headline: "Install Tailscale on this computer".to_string(),
                detail: "Install Tailscale (Standalone on macOS, or Windows installer) and sign in with the same account you will use on your phone.".to_string(),
                button_label: Some("Install Tailscale"),
                open_url: Some(TAILSCALE_DOWNLOAD_URL),
                show_https_notice: false,
            },
            TailscaleState::Stopped => SetupAction {
                step_index: 2,
                headline: "Tailscale is turned off".to_string(),
                detail: "Open the Tailscale app on this computer and turn it on. Paddock will detect it automatically.".to_string(),
                button_label: None,
                open_url: None,
                show_https_notice: false,
            },
            TailscaleState::NeedsLogin => SetupAction {
                step_index: 2,
                headline: "Sign in to Tailscale".to_string(),
                detail: "Sign in to Tailscale on this computer with the same account as your phone.".to_string(),
                button_label: None,
                open_url: None,
                show_https_notice: false,
            },
            TailscaleState::NeedsHttps => SetupAction {
                step_index: 3,
                headline: "Enable MagicDNS and HTTPS".to_string(),
                detail: "Open the Tailscale DNS admin page and turn on MagicDNS and HTTPS Certificates.".to_string(),
                button_label: Some("Open DNS page"),
                open_url: Some(TAILSCALE_DNS_ADMIN_URL),
                show_https_notice: true,
            },
            TailscaleState::PortInUse { port } => SetupAction {
                step_index: 3,
                headline: format!("Port {port} is in use by another serve entry"),
                detail: "Paddock will not overwrite another tailscale serve rule. Change paddock.remote.httpsPort in settings or free that port.".to_string(),
                button_label: None,
                open_url: None,
                show_https_notice: false,
            },
            TailscaleState::FunnelConflict { port } => SetupAction {
                step_index: 3,
                headline: format!("Public Funnel is enabled on port {port}"),
                detail: "Paddock refuses to expose terminals on a public Funnel port. Turn off Funnel on this port or pick another httpsPort.".to_string(),
                button_label: None,
                open_url: None,
                show_https_notice: false,
            },
            TailscaleState::ServeError { message } => SetupAction {
                step_index: 3,
                headline: "Could not start tailscale serve".to_string(),
                detail: message.clone(),
                button_label: None,
                open_url: None,
                show_https_notice: false,
            },
            TailscaleState::Ready | TailscaleState::Manual => SetupAction {
                step_index: 3,
                headline: "Ready".to_string(),
                detail: String::new(),
                button_label: None,
                open_url: None,
                show_https_notice: false,
            },
        }
    }

    /// 마지막 접속 시각을 사람이 읽기 쉬운 짧은 문구로 바꾼다.
    pub fn last_seen_label(
        last_seen: u64,
        now_secs: u64,
        connected: bool,
    ) -> String {
        if connected {
            return "Connected now".to_string();
        }
        let age = Duration::from_secs(now_secs.saturating_sub(last_seen));
        let secs = age.as_secs();
        if secs < 60 {
            "Last used just now".to_string()
        } else if secs < 3600 {
            format!("Last used {}m ago", secs / 60)
        } else if secs < 86_400 {
            format!("Last used {}h ago", secs / 3600)
        } else {
            format!("Last used {}d ago", secs / 86_400)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status_with(state: TailscaleState) -> GatewayStatus {
        GatewayStatus {
            pid: 1,
            port: 50000,
            https_port: 8443,
            expected_host: "pc.tail.ts.net:8443".into(),
            expected_login: "me@example.com".into(),
            tailscale_state: state,
            url: Some("https://pc.tail.ts.net:8443".into()),
            daemon_compatible: true,
            n_devices: 2,
            n_connections: 1,
            connected_device_ids: vec!["d1".into()],
            pairing_open: false,
            pairing_closed_reason: None,
            binary_fingerprint: None,
        }
    }

    #[test]
    fn test_default_off_and_state_transitions() {
        let now = Instant::now();
        let mut model = RemoteModel::new(false, 8443);
        assert_eq!(model.screen(now), Screen::Off);
        assert_eq!(model.status_bar_label(), None);
        assert_eq!(model.automation_token(), "remote=off");

        model.enabled = true;
        model.status = Some(status_with(TailscaleState::NeedsHttps));
        assert_eq!(model.screen(now), Screen::SetupNeeded);
        let action = model.setup_action();
        assert_eq!(action.step_index, 3);
        assert_eq!(action.button_label, Some("Open DNS page"));
        assert!(action.show_https_notice);
        assert_eq!(model.status_bar_label(), Some(("Remote \u{00b7} Setup".into(), false)));

        model.status = Some(status_with(TailscaleState::Ready));
        assert_eq!(model.screen(now), Screen::Ready);
        assert_eq!(model.status_bar_label(), Some(("Remote \u{00b7} 2".into(), true)));

        model.pairing = Some(ActivePairing { code: "abcd1234".into(), opened_at: now, expires_in_secs: 300 });
        assert_eq!(model.screen(now), Screen::Pairing);
        assert_eq!(model.pairing_url().as_deref(), Some("https://pc.tail.ts.net:8443/#pair=abcd1234"));
    }

    #[test]
    fn test_setup_action_covers_each_tailscale_state() {
        let mut model = RemoteModel::new(true, 8443);
        model.status = Some(status_with(TailscaleState::NotInstalled));
        assert_eq!(model.setup_action().button_label, Some("Install Tailscale"));
        model.status = Some(status_with(TailscaleState::PortInUse { port: 8443 }));
        assert!(model.setup_action().headline.contains("8443"));
        model.status = Some(status_with(TailscaleState::FunnelConflict { port: 8443 }));
        assert!(model.setup_action().headline.contains("Funnel"));
    }
}
