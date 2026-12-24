//! 탭 줄 오른쪽의 `Use another AI` 단추, 답을 돌려보내는 단추, 붙이기 단추.
use gpui_kit::{
    Context, Div, InteractiveElement, MouseButton, MouseDownEvent, ParentElement, Stateful, StatefulInteractiveElement,
    Styled, div,
};
use paddock_core::agent_provider::Providers;
use paddock_core::theme::{account_picker, files_header, tab};

use super::link_actions::BackButton;
use crate::chrome::zpx;
use crate::look::colors;
use crate::terminal::paint::hsla;
use crate::window_view::WorkWindow;

/// 지금 보는 터미널에서 에이전트가 돌 때만 있는 단추. 누르면 다른 AI에게 의견을 묻거나 일을 넘기는 창이 열린다.
pub fn use_another_ai_button(
    window_view: &WorkWindow,
    cx: &mut Context<WorkWindow>,
) -> Option<Stateful<Div>> {
    window_view.another_ai_terminal().map(|_| {
        div()
            .id("use-another-ai")
            .flex_none()
            .h(zpx(account_picker::HEIGHT))
            .mb(zpx(tab::ADD_MARGIN_BOTTOM))
            .px(zpx(account_picker::PADDING_X))
            .flex()
            .items_center()
            .rounded(zpx(account_picker::RADIUS))
            .text_size(zpx(account_picker::TEXT_SIZE))
            // 테두리와 바탕으로 단추임을 보인다. 강조색은 `Send answer to …`·`Paste …` 단추의 것이라 쓰지 않는다.
            .border_1()
            .border_color(hsla(colors().control_border))
            .bg(hsla(colors().control_bg))
            .text_color(hsla(colors().fg_muted))
            .cursor_pointer()
            .hover(|style| style.bg(hsla(colors().hover_bg)).text_color(hsla(colors().fg)))
            .tooltip(crate::usage::bar::tooltip("Ask another AI for an opinion, or hand this work over".to_string()))
            .child("Use another AI")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseDownEvent, window, cx| this.begin_use_another_ai(window, cx)),
            )
    })
}

/// 의견을 물은 대상 터미널을 보고 있을 때 있는 단추: 답이 끝났으면 `Send answer to <도구>`, 기록에서 못 찾았으면 `Send selection to <도구>`.
/// 눌러도 Enter는 가지 않는다. 글이 원래 터미널의 입력 줄에 놓일 뿐이다. 눌러도 키 입력은 터미널에 남는다(`window.prevent_default()`로 탭 줄이 초점을 가져가지 못하게 한다).
pub fn back_button(
    window_view: &WorkWindow,
    cx: &mut Context<WorkWindow>,
) -> Option<Stateful<Div>> {
    let id = window_view.focused_terminal()?;
    let kind = window_view.back_button_of(id)?;
    let link = window_view.links.get(id)?;
    let tool = Providers::find(&link.origin_provider).map_or("the original terminal", |provider| provider.title);
    let (label, tip) = match kind {
        BackButton::Answer => (format!("Send answer to {tool}"), format!("Send this answer to {tool}'s prompt.")),
        BackButton::Selection => {
            (format!("Send selection to {tool}"), format!("Send the selected text to {tool}'s prompt."))
        }
        BackButton::NeedsSelection => (
            format!("Send selection to {tool}"),
            "Select the answer in the terminal first. Paddock cannot read this tool's conversation.".to_string(),
        ),
    };
    let accent = hsla(colors().accent);
    let button = div()
        .id("send-back")
        .flex_none()
        .h(zpx(account_picker::HEIGHT))
        .mb(zpx(tab::ADD_MARGIN_BOTTOM))
        .px(zpx(account_picker::PADDING_X))
        .flex()
        .items_center()
        .rounded(zpx(account_picker::RADIUS))
        .text_size(zpx(account_picker::TEXT_SIZE))
        .border_1()
        .border_color(accent)
        .text_color(accent)
        .tooltip(crate::usage::bar::tooltip(tip))
        .child(label);
    Some(match kind {
        BackButton::Answer => button.cursor_pointer().hover(|style| style.bg(hsla(colors().hover_bg))).on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                window.prevent_default();
                this.send_answer_back(id, window, cx)
            }),
        ),
        BackButton::Selection => {
            button.cursor_pointer().hover(|style| style.bg(hsla(colors().hover_bg))).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    this.send_selection_back(id, window, cx)
                }),
            )
        }
        // 흐린 단추도 눌렀을 때 초점을 빼앗지 않는다.
        BackButton::NeedsSelection => button.opacity(files_header::DISABLED_OPACITY).on_mouse_down(
            MouseButton::Left,
            cx.listener(|_this, _event: &MouseDownEvent, window, _cx| window.prevent_default()),
        ),
    })
}

/// 지금 보는 터미널에 붙이려고 들고 있는 글이 있을 때만 있는 단추 둘: 강조한 `Paste question`(·`Paste handover`·`Paste answer`)과 버리는 `×`.
pub fn held_buttons(
    window_view: &WorkWindow,
    cx: &mut Context<WorkWindow>,
) -> Option<Div> {
    window_view.held_kind_of_focused().map(|(id, kind)| {
        let accent = hsla(colors().accent);
        let button = |name: &'static str| {
            div()
                .id(name)
                .flex_none()
                .h(zpx(account_picker::HEIGHT))
                .mb(zpx(tab::ADD_MARGIN_BOTTOM))
                .px(zpx(account_picker::PADDING_X))
                .flex()
                .items_center()
                .rounded(zpx(account_picker::RADIUS))
                .text_size(zpx(account_picker::TEXT_SIZE))
                .cursor_pointer()
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .child(
                button("paste-held")
                    .border_1()
                    .border_color(accent)
                    .text_color(accent)
                    .hover(|style| style.bg(hsla(colors().hover_bg)))
                    .tooltip(crate::usage::bar::tooltip(format!("Send the {} to this terminal's prompt.", kind.noun())))
                    .child(kind.paste_label())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                            window.prevent_default();
                            this.paste_held(id, window, cx)
                        }),
                    ),
            )
            .child(
                button("discard-held")
                    .text_color(hsla(colors().fg_muted))
                    .hover(|style| style.bg(hsla(colors().hover_bg)).text_color(hsla(colors().fg)))
                    .tooltip(crate::usage::bar::tooltip("Discard".to_string()))
                    .child("\u{d7}")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                            window.prevent_default();
                            this.discard_held(id, window, cx)
                        }),
                    ),
            )
    })
}

/// 지금 보는 터미널에 선제 감시(Auto-check)가 켜져 있을 때의 단추:
/// 미승인 지적(`pending_issue`)이 있으면 `Send issue` + `Dismiss`, 평소에는 `Auto-check X/Y ×`를 보인다.
pub fn watchdog_buttons(
    window_view: &WorkWindow,
    cx: &mut Context<WorkWindow>,
) -> Option<Div> {
    let id = window_view.focused_terminal()?;
    let wd = window_view.watchdogs.get(id)?;
    let accent = hsla(colors().accent);
    let make_btn = |name: &'static str| {
        div()
            .id(name)
            .flex_none()
            .h(zpx(account_picker::HEIGHT))
            .mb(zpx(tab::ADD_MARGIN_BOTTOM))
            .px(zpx(account_picker::PADDING_X))
            .flex()
            .items_center()
            .rounded(zpx(account_picker::RADIUS))
            .text_size(zpx(account_picker::TEXT_SIZE))
            .border_1()
            .cursor_pointer()
            .hover(|style| style.bg(hsla(colors().hover_bg)))
    };
    if let Some(issue) = &wd.pending_issue {
        let send = make_btn("watchdog-send-issue")
            .border_color(accent)
            .text_color(accent)
            .tooltip(crate::usage::bar::tooltip(issue.clone()))
            .child("Send issue")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    this.send_watchdog_issue(id, cx)
                }),
            );
        let dismiss = make_btn("watchdog-dismiss-issue")
            .border_color(hsla(colors().control_border))
            .text_color(hsla(colors().fg_muted))
            .tooltip(crate::usage::bar::tooltip("Dismiss this issue and resume Auto-check".to_string()))
            .child("Dismiss")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    this.dismiss_watchdog_issue(id, cx)
                }),
            );
        Some(div().flex_none().flex().flex_row().items_center().gap(zpx(4.0)).child(send).child(dismiss))
    } else {
        let label = if wd.is_running {
            format!("Auto-check ({}/{}\u{2026}) \u{00d7}", wd.checks_done, wd.config.max_checks)
        } else {
            format!("Auto-check ({}/{}) \u{00d7}", wd.checks_done, wd.config.max_checks)
        };
        let stop = make_btn("watchdog-stop")
            .border_color(hsla(colors().control_border))
            .text_color(hsla(colors().fg_muted))
            .tooltip(crate::usage::bar::tooltip("Click to stop Auto-check".to_string()))
            .child(label)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    this.stop_watchdog(id, cx)
                }),
            );
        Some(div().flex_none().flex().flex_row().items_center().child(stop))
    }
}
