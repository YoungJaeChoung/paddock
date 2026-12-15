//! Remote access 중앙 다이얼로그: 꺼짐·Tailscale 설정 안내·켜짐(기기 관리)·QR 페어링 4가지 상태를 그린다.
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::{
    Context, Div, FocusHandle, FontWeight, InteractiveElement, MouseButton, MouseDownEvent, ParentElement, Styled, div,
};
use paddock_core::theme::text;

use super::model::{RemoteModel, Screen};
use super::qr::{self, QrMatrix};
use crate::chrome::{ButtonKind, button, dialog_sized, zpx};
use crate::look::colors;
use crate::terminal::paint::hsla;
use crate::window_view::WorkWindow;

const DIALOG_WIDTH: f32 = 460.0;

/// 원격 설정 중앙 다이얼로그.
pub fn remote_dialog(
    model: &RemoteModel,
    focus: &FocusHandle,
    cx: &mut Context<WorkWindow>,
) -> Div {
    let now = Instant::now();
    let screen = model.screen(now);
    let title = match screen {
        Screen::Pairing => "Add a phone or browser",
        Screen::Ready => "Remote access \u{00b7} On",
        _ => "Remote access",
    };

    let body = match screen {
        Screen::Off => render_off(model, cx),
        Screen::Starting => render_starting(cx),
        Screen::SetupNeeded => render_setup(model, cx),
        Screen::Ready => render_ready(model, cx),
        Screen::Pairing => render_pairing(model, now, cx),
    };

    dialog_sized(focus, title, DIALOG_WIDTH, body)
}

/// 상태 ①: 기본 꺼짐.
fn render_off(
    model: &RemoteModel,
    cx: &mut Context<WorkWindow>,
) -> Div {
    let palette = colors();
    let mut body = div()
        .flex()
        .flex_col()
        .gap(zpx(12.0))
        .child(div().text_size(zpx(text::UI)).text_color(hsla(palette.fg_muted)).child(
            "View and type in your terminals from your phone browser over Tailscale. No external relay server is used.",
        ))
        .child(
            div()
                .p(zpx(12.0))
                .rounded(zpx(6.0))
                .border_1()
                .border_color(hsla(palette.border))
                .bg(hsla(palette.app_bg))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(zpx(2.0))
                        .child(
                            div()
                                .text_size(zpx(text::UI))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(palette.fg_strong))
                                .child("Remote access"),
                        )
                        .child(
                            div()
                                .text_size(zpx(text::SMALL))
                                .text_color(hsla(palette.fg_muted))
                                .child(format!("Off \u{00b7} HTTPS port {}", model.https_port)),
                        ),
                )
                .child(div().text_size(zpx(text::SMALL)).text_color(hsla(palette.fg_muted)).child("Local only")),
        );

    if let Some(error) = &model.error {
        body = body.child(error_box(error));
    }

    body.child(div().pt(zpx(4.0)).flex().flex_row().justify_end().gap(zpx(8.0)).child(close_button(cx)).child(
        button("Turn on Remote", ButtonKind::Primary).id("remote-turn-on").on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.remote_enable(window, cx);
            }),
        ),
    ))
}

/// 게이트웨이 시작·확인 중.
fn render_starting(cx: &mut Context<WorkWindow>) -> Div {
    let palette = colors();
    div()
        .flex()
        .flex_col()
        .gap(zpx(14.0))
        .child(
            div()
                .text_size(zpx(text::UI))
                .text_color(hsla(palette.fg))
                .child("Starting remote gateway and checking Tailscale\u{2026}"),
        )
        .child(div().flex().flex_row().justify_end().child(close_button(cx)))
}

/// 상태 ②: Tailscale 미설치 / 미로그인 / HTTPS 꺼짐 / 포트 충돌 등 — 막힌 딱 한 가지 단계만 강조.
fn render_setup(
    model: &RemoteModel,
    cx: &mut Context<WorkWindow>,
) -> Div {
    let palette = colors();
    let action = model.setup_action();
    let step_row =
        |index: usize, label: &str| {
            let done = index < action.step_index;
            let current = index == action.step_index;
            let border = if current { palette.warning } else { palette.border };
            let mark = if done {
                ("\u{2713}", palette.terminal_ansi[10])
            } else if current {
                ("!", palette.warning)
            } else {
                ("\u{2022}", palette.fg_muted)
            };
            div()
                .px(zpx(10.0))
                .py(zpx(8.0))
                .rounded(zpx(6.0))
                .border_1()
                .border_color(hsla(border))
                .bg(hsla(palette.app_bg))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(zpx(8.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(8.0))
                        .child(
                            div()
                                .text_size(zpx(text::UI))
                                .font_weight(FontWeight::BOLD)
                                .text_color(hsla(mark.1))
                                .child(mark.0),
                        )
                        .child(
                            div()
                                .text_size(zpx(text::UI))
                                .text_color(hsla(if current { palette.fg_strong } else { palette.fg }))
                                .child(label.to_string()),
                        ),
                )
                .children(done.then(|| {
                    div().text_size(zpx(text::SMALL)).text_color(hsla(palette.terminal_ansi[10])).child("Done")
                }))
        };

    let mut body = div()
        .flex()
        .flex_col()
        .gap(zpx(10.0))
        .child(
            div()
                .text_size(zpx(text::UI))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hsla(palette.fg_strong))
                .child(action.headline.clone()),
        )
        .child(div().text_size(zpx(text::SMALL)).text_color(hsla(palette.fg_muted)).child(action.detail.clone()))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(zpx(6.0))
                .child(step_row(1, "1. Install Tailscale on this computer"))
                .child(step_row(2, "2. Sign in and turn on Tailscale"))
                .child(step_row(3, "3. Enable MagicDNS and HTTPS")),
        );

    if action.show_https_notice {
        body = body.child(
            div()
                .text_size(zpx(text::SMALL))
                .text_color(hsla(palette.fg_muted))
                .child("Enabling HTTPS publishes this device's Tailscale name in the public certificate log. Rename your device in Tailscale first if needed."),
        );
    }

    if let (Some(btn_label), Some(url)) = (action.button_label, action.open_url) {
        body = body.child(div().pt(zpx(2.0)).flex().flex_row().child(
            button(btn_label, ButtonKind::Primary).id("remote-open-external").on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event: &MouseDownEvent, _window, _cx| {
                    this.open_external_url(url);
                }),
            ),
        ));
    }

    body.child(
        div().pt(zpx(6.0)).flex().flex_row().justify_between().gap(zpx(8.0)).child(turn_off_button(cx)).child(
            div()
                .flex()
                .flex_row()
                .gap(zpx(8.0))
                .child(button("Check again", ButtonKind::Secondary).id("remote-check-again").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.remote_refresh(window, cx);
                    }),
                ))
                .child(close_button(cx)),
        ),
    )
}

/// 상태 ③: 정상 켜짐 · 주소 복사 · 연결된 기기 목록 & 폐기 · 기기 추가.
fn render_ready(
    model: &RemoteModel,
    cx: &mut Context<WorkWindow>,
) -> Div {
    let palette = colors();
    let now_secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let status = model.status.as_ref();
    let url = status.and_then(|s| s.url.clone()).unwrap_or_default();
    let connected_ids: Vec<String> = status.map(|s| s.connected_device_ids.clone()).unwrap_or_default();

    let mut body = div().flex().flex_col().gap(zpx(12.0));

    // 접속 주소 줄 + Copy 버튼
    let url_for_copy = url.clone();
    body = body.child(
        div()
            .px(zpx(10.0))
            .py(zpx(8.0))
            .rounded(zpx(6.0))
            .border_1()
            .border_color(hsla(palette.border))
            .bg(hsla(palette.app_bg))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(zpx(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(zpx(text::SMALL))
                    .text_color(hsla(palette.markdown_link))
                    .child(url),
            )
            .child(button("Copy", ButtonKind::Secondary).id("remote-copy-url").on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    this.remote_copy_text(url_for_copy.clone(), "Address copied", cx);
                }),
            )),
    );

    if let Some(notice) = &model.copied_notice {
        body = body
            .child(div().text_size(zpx(text::SMALL)).text_color(hsla(palette.terminal_ansi[10])).child(notice.clone()));
    }

    if let Some(error) = &model.error {
        body = body.child(error_box(error));
    }

    // 기기 목록
    body = body.child(
        div()
            .text_size(zpx(text::SMALL))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(palette.fg_muted))
            .child(format!("Paired devices ({})", model.devices.len())),
    );

    if model.devices.is_empty() {
        body = body.child(
            div()
                .p(zpx(12.0))
                .rounded(zpx(6.0))
                .border_1()
                .border_color(hsla(palette.border))
                .bg(hsla(palette.app_bg))
                .text_size(zpx(text::SMALL))
                .text_color(hsla(palette.fg_muted))
                .child("No devices paired yet. Click Add device to show a one-time QR code for your phone."),
        );
    } else {
        let mut list = div().flex().flex_col().gap(zpx(6.0));
        for device in &model.devices {
            let is_connected = connected_ids.iter().any(|id| id == &device.id);
            let meta = RemoteModel::last_seen_label(device.last_seen, now_secs, is_connected);
            let device_id = device.id.clone();
            let dot_color = if is_connected { palette.terminal_ansi[10] } else { palette.fg_muted };
            list = list.child(
                div()
                    .px(zpx(10.0))
                    .py(zpx(8.0))
                    .rounded(zpx(6.0))
                    .border_1()
                    .border_color(hsla(palette.border))
                    .bg(hsla(palette.app_bg))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(zpx(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(zpx(2.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(zpx(6.0))
                                    .child(div().w(zpx(7.0)).h(zpx(7.0)).rounded(zpx(4.0)).bg(hsla(dot_color)))
                                    .child(
                                        div()
                                            .text_size(zpx(text::UI))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(hsla(palette.fg_strong))
                                            .child(device.name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(zpx(text::SMALL))
                                    .text_color(hsla(palette.fg_muted))
                                    .child(format!("{meta} \u{00b7} Expires after 30 days unused")),
                            ),
                    )
                    .child(
                        button("Revoke", ButtonKind::Destructive)
                            .id(gpui_kit::SharedString::from(format!("remote-revoke-{}", device.id)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.remote_revoke_device(device_id.clone(), window, cx);
                                }),
                            ),
                    ),
            );
        }
        body = body.child(list);
    }

    // 바닥 안내(잠자기 주의)
    body = body.child(
        div()
            .pt(zpx(6.0))
            .border_t_1()
            .border_color(hsla(palette.border_subtle))
            .text_size(zpx(text::SMALL))
            .text_color(hsla(palette.fg_muted))
            .child("Remote stays on if you close this window. Your phone disconnects if this computer goes to sleep."),
    );

    body.child(div().pt(zpx(4.0)).flex().flex_row().justify_between().gap(zpx(8.0)).child(turn_off_button(cx)).child(
        div().flex().flex_row().gap(zpx(8.0)).child(close_button(cx)).child(
            button("+ Add device", ButtonKind::Primary).id("remote-add-device").on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.remote_open_pairing(window, cx);
                }),
            ),
        ),
    ))
}

/// 상태 ④: 5분짜리 1회용 QR 페어링 화면.
fn render_pairing(
    model: &RemoteModel,
    now: Instant,
    cx: &mut Context<WorkWindow>,
) -> Div {
    let palette = colors();
    let pairing_url = model.pairing_url().unwrap_or_default();
    let remaining = model.pairing.as_ref().map(|p| p.formatted_remaining(now)).unwrap_or_else(|| "0:00".to_string());
    let login = model.status.as_ref().map(|s| s.expected_login.clone()).unwrap_or_default();
    let qr_element = match qr::encode(&pairing_url) {
        Ok(matrix) => render_qr_matrix(&matrix),
        Err(_) => div().text_size(zpx(text::SMALL)).text_color(hsla(palette.danger)).child("URL too long for QR"),
    };

    let url_for_copy = pairing_url.clone();
    let mut body = div().flex().flex_col().gap(zpx(12.0));

    body = body.child(
        div()
            .p(zpx(12.0))
            .rounded(zpx(8.0))
            .border_1()
            .border_color(hsla(palette.border))
            .bg(hsla(palette.app_bg))
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(14.0))
            .child(qr_element)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(zpx(6.0))
                    .child(
                        div()
                            .text_size(zpx(text::SMALL))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla(palette.warning))
                            .child(format!("One-time code \u{00b7} {remaining} left")),
                    )
                    .child(
                        div()
                            .text_size(zpx(text::SMALL))
                            .text_color(hsla(palette.fg))
                            .child("1. Turn on Tailscale on your phone"),
                    )
                    .child(
                        div()
                            .text_size(zpx(text::SMALL))
                            .text_color(hsla(palette.fg))
                            .child("2. Scan this QR with your camera"),
                    )
                    .child(
                        div()
                            .text_size(zpx(text::SMALL))
                            .text_color(hsla(palette.fg))
                            .child("3. Add to Home Screen in browser"),
                    ),
            ),
    );

    if let Some(notice) = &model.copied_notice {
        body = body
            .child(div().text_size(zpx(text::SMALL)).text_color(hsla(palette.terminal_ansi[10])).child(notice.clone()));
    }

    body = body.child(div().text_size(zpx(text::SMALL)).text_color(hsla(palette.fg_muted)).child(format!(
        "Only devices signed into {login} on Tailscale can use this code. It expires after one use or 5 minutes."
    )));

    body.child(
        div()
            .pt(zpx(4.0))
            .flex()
            .flex_row()
            .justify_between()
            .gap(zpx(8.0))
            .child(button("Copy pairing link", ButtonKind::Secondary).id("remote-copy-pair").on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    this.remote_copy_text(url_for_copy.clone(), "Pairing link copied", cx);
                }),
            ))
            .child(button("Done", ButtonKind::Primary).id("remote-pair-done").on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.remote_close_pairing(window, cx);
                }),
            )),
    )
}

/// QR 격자를 흰 바탕(quiet zone 포함) 위 검은 사각형으로 그린다.
fn render_qr_matrix(matrix: &QrMatrix) -> Div {
    let cell = (140.0 / (matrix.size as f32)).clamp(2.5, 5.0);
    let pad = cell * 2.0;
    let mut grid = div().p(zpx(pad)).rounded(zpx(6.0)).bg(hsla(0xffffff)).flex().flex_col();
    for y in 0..matrix.size {
        let mut row = div().flex().flex_row();
        for x in 0..matrix.size {
            let color = if matrix.is_dark(x, y) { 0x111827 } else { 0xffffff };
            row = row.child(div().w(zpx(cell)).h(zpx(cell)).bg(hsla(color)));
        }
        grid = grid.child(row);
    }
    grid
}

fn error_box(message: &str) -> Div {
    let palette = colors();
    div()
        .px(zpx(10.0))
        .py(zpx(8.0))
        .rounded(zpx(6.0))
        .border_1()
        .border_color(hsla(palette.danger))
        .bg(hsla(palette.app_bg))
        .text_size(zpx(text::SMALL))
        .text_color(hsla(palette.danger))
        .child(message.to_string())
}

fn close_button(cx: &mut Context<WorkWindow>) -> gpui_kit::Stateful<Div> {
    button("Close", ButtonKind::Secondary).id("remote-close").on_mouse_down(
        MouseButton::Left,
        cx.listener(|this, _event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            this.cancel_overlay(window, cx);
        }),
    )
}

fn turn_off_button(cx: &mut Context<WorkWindow>) -> gpui_kit::Stateful<Div> {
    button("Turn off", ButtonKind::Secondary).id("remote-turn-off").on_mouse_down(
        MouseButton::Left,
        cx.listener(|this, _event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            this.remote_disable(window, cx);
        }),
    )
}
