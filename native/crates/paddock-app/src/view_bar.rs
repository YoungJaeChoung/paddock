//! 사이드바 맨 위의 보기 줄: 왼쪽에 지금 보는 보기(Work) 단추, 오른쪽 끝에 빠른 설정을 여는 톱니.
//!
//! 단추 그림은 기존 앱과 같은 codicons다(Work는 list-tree, Source control은 source-control, 빠른 설정은 settings-gear).
//! 둘째 단추는 Source control 보기이고 변경 수 배지가 붙는다. 기존 앱의 Extensions 보기 단추 자리는 비워 둔다(해당 보기가 아직 없다).
//! 사이드바를 접으면 이 줄도 함께 접힌다.
use gpui_kit::{
    Context, Div, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement,
    StatefulInteractiveElement, Styled, div,
};
use paddock_core::theme::{view_badge, view_bar as size};

use crate::chrome::zpx;
use crate::icons::{Icon, icon};
use crate::look::colors;
use crate::scm::SidebarView;
use crate::scm::model::badge_text;
use crate::terminal::paint::hsla;
use crate::window_view::WorkWindow;

/// 보기 단추 하나의 바깥 상자(30x28). 안 그림은 호출자가 넣는다.
fn view_button() -> Div {
    div()
        .flex_none()
        .w(zpx(size::BUTTON_WIDTH))
        .h(zpx(size::BUTTON_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .rounded(zpx(size::BUTTON_RADIUS))
}

/// 보기 단추 하나: 켜진 보기는 `current_bg` 바탕에 강조색 그림이고, 아니면 흐린 그림이며 위에 올리면 바탕이 생긴다.
fn view_choice(
    id: &'static str,
    label: &'static str,
    active: bool,
    picture: Icon,
    badge: Option<String>,
    view: SidebarView,
    cx: &mut Context<WorkWindow>,
) -> gpui_kit::Stateful<Div> {
    let palette = colors();
    let button = view_button()
        .id(id)
        .relative()
        .cursor_pointer()
        .tooltip(crate::usage::bar::tooltip(label.to_string()))
        .child(icon(picture, size::ICON_SIZE, if active { palette.accent } else { palette.fg_muted }))
        .children(badge.map(|text| {
            div()
                .absolute()
                .top(zpx(view_badge::TOP))
                .left(zpx(view_badge::LEFT))
                .min_w(zpx(view_badge::MIN_WIDTH))
                .h(zpx(view_badge::HEIGHT))
                .px(zpx(view_badge::PADDING_X))
                .rounded(zpx(view_badge::HEIGHT / 2.0))
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(palette.badge_bg))
                .text_color(hsla(palette.badge_fg))
                .text_size(zpx(view_badge::TEXT_SIZE))
                .font_weight(gpui_kit::FontWeight::BOLD)
                .child(text)
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.show_sidebar_view(view, window, cx);
            }),
        );
    if active { button.bg(hsla(palette.current_bg)) } else { button.hover(|style| style.bg(hsla(colors().hover_bg))) }
}

/// 보기 줄. 왼쪽부터 Work·Source control 단추(변경 수 배지 포함)이고, 톱니를 누르면 빠른 설정 패널이 열리거나 닫힌다.
pub fn view_bar(
    window_view: &WorkWindow,
    cx: &mut Context<WorkWindow>,
) -> impl IntoElement {
    let palette = colors();
    let current = window_view.scm.view;
    let badge = badge_text(window_view.git.n_changes());
    div()
        .flex_none()
        .h(zpx(size::HEIGHT))
        .px(zpx(size::PADDING_X))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(size::GAP))
        .border_b_1()
        .border_color(hsla(palette.border_subtle))
        .child(view_choice(
            "view-work",
            "Work",
            current == SidebarView::Work,
            Icon::ListTree,
            None,
            SidebarView::Work,
            cx,
        ))
        .child(view_choice(
            "view-scm",
            "Source control",
            current == SidebarView::SourceControl,
            Icon::SourceControl,
            badge,
            SidebarView::SourceControl,
            cx,
        ))
        .child(div().flex_1())
        .child({
            let remote_status = window_view.remote.model.status_bar_label();
            let remote_open = window_view.overlay == crate::overlay::Overlay::Remote;
            let remote_dot = remote_status
                .as_ref()
                .map(|(_, ready)| if *ready { palette.terminal_ansi[10] } else { palette.warning });
            let remote_tip = match &remote_status {
                Some((label, _)) => format!("Remote access ({label})"),
                None => "Remote access (Off)".to_string(),
            };
            let btn = view_button()
                .id("remote-access-button")
                .group("remote-access-button")
                .relative()
                .cursor_pointer()
                .tooltip(crate::usage::bar::tooltip(remote_tip))
                .child(
                    icon(
                        Icon::DeviceMobile,
                        size::ICON_SIZE,
                        if remote_open { palette.accent } else { palette.fg_muted },
                    )
                    .group_hover("remote-access-button", |style| style.text_color(hsla(colors().fg))),
                )
                .children(remote_dot.map(|dot_color| {
                    div()
                        .absolute()
                        .top(zpx(4.0))
                        .right(zpx(4.0))
                        .w(zpx(6.0))
                        .h(zpx(6.0))
                        .rounded(zpx(3.0))
                        .bg(hsla(dot_color))
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_remote(window, cx);
                    }),
                );
            if remote_open {
                btn.bg(hsla(palette.current_bg))
            } else {
                btn.hover(|style| style.bg(hsla(colors().hover_bg)))
            }
        })
        .child(
            view_button()
                .id("quick-settings-button")
                .group("quick-settings-button")
                .cursor_pointer()
                .hover(|style| style.bg(hsla(colors().hover_bg)))
                .tooltip(crate::usage::bar::tooltip("Quick settings".to_string()))
                .child(
                    icon(Icon::SettingsGear, size::ICON_SIZE, palette.fg_muted)
                        .group_hover("quick-settings-button", |style| style.text_color(hsla(colors().fg))),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.toggle_quick_settings(window, cx);
                    }),
                ),
        )
}
