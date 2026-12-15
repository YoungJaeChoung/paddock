//! Remote access 창의 동작: 게이트웨이 시작·정지·상태 조회·QR 페어링·기기 폐기·클립보드 복사·외부 링크 열기.
use std::time::{Duration, Instant};

use gpui_kit::{ClipboardItem, Context, Window};
use paddock_core::settings_text::key;
use serde_json::Value;

use super::client;
use super::model::ActivePairing;
use crate::overlay::Overlay;
use crate::settings::{Settings, write_native};
use crate::window_view::WorkWindow;

/// 게이트웨이 확인·시작 결과를 기다리는 최대 횟수(40ms마다 한 번이라 16초). 넘으면 busy를 풀고 오류를 보인다.
const REMOTE_WAIT_TICKS: u32 = 400;
/// 끄기 결과를 기다리는 최대 횟수(40초). 게이트웨이 정지 대기 10초와 serve 항목 거두기(명령 두 번, 각 5초)를 합친 실제 최대(약 25초)보다 길다.
const REMOTE_DISABLE_WAIT_TICKS: u32 = 1000;

impl WorkWindow {
    /// 앱 시작 뒤 원격 설정이 켜져 있으면 백그라운드에서 게이트웨이를 확보하고 상태를 읽는다.
    ///
    /// 꺼져 있으면 지난번에 끄지 못하고 남은 게이트웨이나 `tailscale serve` 항목이 있을 때만 정리한다
    /// (둘 다 없으면 어떤 프로세스도 실행하지 않는다).
    pub(crate) fn remote_startup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = Settings::load();
        let enabled = settings.values().remote_enabled();
        let https_port = settings.values().remote_https_port();
        self.remote.model.enabled = enabled;
        self.remote.model.https_port = https_port;
        if enabled {
            self.remote_ensure_and_load(https_port, window, cx);
        } else {
            std::thread::spawn(|| {
                let _ = client::shut_down_remote();
            });
        }
    }

    /// 보기 줄 폰 아이콘 또는 하단 상태 줄을 눌렀을 때 원격 설정 창을 연다.
    pub(crate) fn open_remote(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = Settings::load();
        self.remote.model.enabled = settings.values().remote_enabled();
        self.remote.model.https_port = settings.values().remote_https_port();
        self.remote.model.copied_notice = None;
        self.open_overlay(Overlay::Remote, window, cx);
        if self.remote.model.enabled {
            self.remote_ensure_and_load(self.remote.model.https_port, window, cx);
        }
    }

    /// 원격 접속을 켠다(네이티브 설정 저장 → 게이트웨이 실행 확보 → 상태·기기 목록 읽기).
    pub(crate) fn remote_enable(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = write_native(key::REMOTE_ENABLED, Value::Bool(true)) {
            self.remote.model.error = Some(format!("Could not save setting: {error}"));
            cx.notify();
            return;
        }
        self.remote.model.enabled = true;
        self.remote.model.error = None;
        self.remote.model.copied_notice = None;
        let port = self.remote.model.https_port;
        self.remote_ensure_and_load(port, window, cx);
    }

    /// 원격 접속을 끈다(네이티브 설정 저장 → 게이트웨이 종료·남은 serve 항목 거두기 → 상태 초기화).
    ///
    /// 종료나 거두기가 실패하면 창에 오류를 보인다. 설정은 이미 꺼짐이라 다음 앱 시작 때 같은 정리를 다시 시도한다.
    pub(crate) fn remote_disable(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = write_native(key::REMOTE_ENABLED, Value::Bool(false));
        self.remote.model.enabled = false;
        self.remote.model.busy = false;
        self.remote.model.status = None;
        self.remote.model.devices.clear();
        self.remote.model.pairing = None;
        self.remote.model.error = None;
        self.remote.model.copied_notice = None;
        cx.notify();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(client::shut_down_remote());
        });
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let mut finished = false;
                for _ in 0..REMOTE_DISABLE_WAIT_TICKS {
                    if let Ok(result) = rx.try_recv() {
                        finished = true;
                        let _ = entity.update(cx, |this, cx| {
                            if let Err(error) = result
                                && !this.remote.model.enabled
                            {
                                this.remote.model.error = Some(format!("Could not turn off remote access: {error}"));
                                cx.notify();
                            }
                        });
                        break;
                    }
                    cx.background_executor().timer(Duration::from_millis(40)).await;
                }
                if !finished {
                    let _ = entity.update(cx, |this, cx| {
                        if !this.remote.model.enabled {
                            this.remote.model.error = Some("Turning off remote access is taking too long.".to_string());
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
    }

    /// `Check again` 버튼: 게이트웨이에 Tailscale 즉시 재확인을 요청한다.
    pub(crate) fn remote_refresh(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let https_port = self.remote.model.https_port;
        self.remote.model.busy = true;
        self.remote.model.error = None;
        cx.notify();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = client::refresh_tailscale().or_else(|_| client::ensure_gateway(https_port)).map(|status| {
                let devices = client::list_devices().unwrap_or_default();
                (status, devices)
            });
            let _ = tx.send(result);
        });
        self.remote_await_status(rx, window, cx);
    }

    /// `+ Add device` 버튼: 5분짜리 1회용 QR 페어링 창을 연다.
    pub(crate) fn remote_open_pairing(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remote.model.error = None;
        self.remote.model.copied_notice = None;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(client::open_pairing());
        });
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                for _ in 0..100 {
                    if let Ok(result) = rx.try_recv() {
                        let _ = entity.update(cx, |this, cx| {
                            match result {
                                Ok(opened) => {
                                    this.remote.model.pairing =
                                        Some(ActivePairing::from_opened(opened, Instant::now()));
                                }
                                Err(error) => {
                                    this.remote.model.error = Some(error.to_string());
                                }
                            }
                            cx.notify();
                        });
                        break;
                    }
                    cx.background_executor().timer(Duration::from_millis(30)).await;
                }
            })
            .detach();
    }

    /// QR 화면에서 `Done`을 누르면 목록 화면으로 돌아가고 최신 기기 목록을 다시 읽는다.
    pub(crate) fn remote_close_pairing(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remote.model.pairing = None;
        self.remote.model.copied_notice = None;
        cx.notify();
        if self.remote.model.enabled {
            let port = self.remote.model.https_port;
            self.remote_ensure_and_load(port, window, cx);
        }
    }

    /// 페어링된 기기 하나를 폐기한다.
    pub(crate) fn remote_revoke_device(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remote.model.error = None;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = client::revoke_device(&id).and_then(|()| {
                let status = client::query_status()?;
                let devices = client::list_devices().unwrap_or_default();
                Ok((status, devices))
            });
            let _ = tx.send(result);
        });
        self.remote_await_status(rx, window, cx);
    }

    /// 주소나 페어링 링크를 클립보드에 복사한다.
    pub(crate) fn remote_copy_text(
        &mut self,
        text: String,
        notice: &'static str,
        cx: &mut Context<Self>,
    ) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.remote.model.copied_notice = Some(notice.to_string());
        cx.notify();
    }

    /// 외부 웹 주소(Tailscale 내려받기·DNS 관리 콘솔)를 시스템 기본 브라우저로 연다.
    pub(crate) fn open_external_url(
        &self,
        url: &str,
    ) {
        let url = url.to_string();
        std::thread::spawn(move || {
            #[cfg(target_os = "macos")]
            let _ = std::process::Command::new("open").arg(&url).spawn();
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                let _ = std::process::Command::new("cmd")
                    .args(["/C", "start", "", &url])
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn();
            }
            #[cfg(all(unix, not(target_os = "macos")))]
            let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
        });
    }

    /// 백그라운드에서 게이트웨이를 확보하고 상태·기기 목록을 읽어 모델에 반영한다.
    fn remote_ensure_and_load(
        &mut self,
        https_port: u16,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remote.model.busy = true;
        self.remote.model.error = None;
        cx.notify();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = client::ensure_gateway(https_port).map(|status| {
                let devices = client::list_devices().unwrap_or_default();
                (status, devices)
            });
            let _ = tx.send(result);
        });
        self.remote_await_status(rx, window, cx);
    }

    fn remote_await_status(
        &mut self,
        rx: std::sync::mpsc::Receiver<
            std::io::Result<(
                paddock_protocol::remote_control::GatewayStatus,
                Vec<paddock_protocol::remote_control::DeviceInfo>,
            )>,
        >,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let mut answered = false;
                for _ in 0..REMOTE_WAIT_TICKS {
                    if let Ok(result) = rx.try_recv() {
                        answered = true;
                        let _ = entity.update(cx, |this, cx| {
                            this.remote.model.busy = false;
                            match result {
                                Ok((status, devices)) => {
                                    // 페어링이 수락되어 닫혔으면 자동으로 QR 화면을 닫고 기기 목록을 보인다.
                                    if !status.pairing_open && this.remote.model.pairing.is_some() {
                                        this.remote.model.pairing = None;
                                    }
                                    this.remote.model.status = Some(status);
                                    this.remote.model.devices = devices;
                                    this.remote.model.error = None;
                                }
                                Err(error) => {
                                    this.remote.model.error = Some(error.to_string());
                                }
                            }
                            cx.notify();
                        });
                        break;
                    }
                    cx.background_executor().timer(Duration::from_millis(40)).await;
                }
                // 답이 끝내 안 오면 busy를 풀어 버튼이 다시 눌리게 하고 이유를 보인다.
                if !answered {
                    let _ = entity.update(cx, |this, cx| {
                        this.remote.model.busy = false;
                        this.remote.model.error =
                            Some("The remote gateway did not answer in time. Try again.".to_string());
                        cx.notify();
                    });
                }
            })
            .detach();
    }

    /// 원격이 켜져 있는 동안 5초마다(원격 창이 열려 있으면 1초마다) 게이트웨이 상태를 조용히 갱신한다.
    pub(crate) fn remote_watch_loop(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let mut ticks: u32 = 0;
                // 연속으로 상태를 못 읽은 횟수. 한 번의 지연으로 상태 줄이 깜빡이지 않게 두 번째부터 "게이트웨이 없음"으로 본다.
                let mut n_failed_polls: u32 = 0;
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    ticks = ticks.wrapping_add(1);
                    let Ok((enabled, dialog_open, pairing_active)) = entity.update(cx, |this, cx| {
                        let dialog_open = this.overlay == Overlay::Remote;
                        let pairing_active = this.remote.model.pairing.is_some();
                        if dialog_open && pairing_active {
                            cx.notify();
                        }
                        (this.remote.model.enabled, dialog_open, pairing_active)
                    }) else {
                        break;
                    };
                    if !enabled {
                        continue;
                    }
                    let should_poll =
                        if dialog_open || pairing_active { ticks.is_multiple_of(2) } else { ticks.is_multiple_of(10) };
                    if !should_poll {
                        continue;
                    }
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let polled = client::query_status().ok().map(|status| {
                            let devices = client::list_devices().unwrap_or_default();
                            (status, devices)
                        });
                        let _ = tx.send(polled);
                    });
                    for _ in 0..200 {
                        if let Ok(polled) = rx.try_recv() {
                            n_failed_polls = if polled.is_some() { 0 } else { n_failed_polls + 1 };
                            let gateway_gone = n_failed_polls >= 2;
                            let _ = entity.update(cx, |this, cx| {
                                // 켜는 중(busy)에는 게이트웨이가 아직 안 떴을 수 있어 건드리지 않는다.
                                if !this.remote.model.enabled || (polled.is_none() && this.remote.model.busy) {
                                    return;
                                }
                                match polled {
                                    Some((status, devices)) => {
                                        if !status.pairing_open && this.remote.model.pairing.is_some() {
                                            this.remote.model.pairing = None;
                                        }
                                        let changed = this.remote.model.status.as_ref() != Some(&status)
                                            || this.remote.model.devices != devices;
                                        this.remote.model.status = Some(status);
                                        this.remote.model.devices = devices;
                                        if changed {
                                            cx.notify();
                                        }
                                    }
                                    // 게이트웨이가 죽었다: 상태 줄이 옛 "Remote · N"을 남기지 않고 설정 필요로 바뀐다.
                                    None if gateway_gone && this.remote.model.status.is_some() => {
                                        this.remote.model.status = None;
                                        this.remote.model.devices.clear();
                                        this.remote.model.pairing = None;
                                        cx.notify();
                                    }
                                    None => {}
                                }
                            });
                            break;
                        }
                        cx.background_executor().timer(Duration::from_millis(25)).await;
                    }
                }
            })
            .detach();
    }
}
