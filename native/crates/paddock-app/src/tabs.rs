//! 본문 위 탭 줄: 사이드바 접기 단추, 선택한 터미널이 속한 묶음(작업 폴더 또는 Unassigned 묶음)의 탭, 파일 탭 열, 칸 나누기 단추 둘.
//! 단추 그림은 기존 앱과 같은 codicons다(사이드바 접기 layout-sidebar-left(접힘은 -off)·닫기 close·새 터미널 add·넘김 chevron-left/right·
//! 계정 account+chevron-down·가지 git-branch·칸 나누기 split-horizontal/vertical).
//!
//! 칸이 나뉘어 있으면 탭은 그 터미널이 든 칸 바로 위에 놓인다. 왼쪽 가장자리가 같은 칸들이 한 열이고, 열마다 탭 묶음이
//! 그 열의 가로 구간에 놓이며, 열의 맨 위 칸이 아닌 칸은 자기 위에 탭 줄을 따로 가진다(`pane_tab_row`). 탭이 열의 폭을
//! 넘치면 묶음이 가로로 스크롤되고, 가장자리 흐림·넘김 단추·가려진 쪽에 읽지 않은 완료가 있을 때의 점이 붙는다.
//! 묶음에 열린 파일이 있으면 파일 칸이 터미널 열들 오른쪽의 마지막 열이 되어 그 열에 파일 탭이 놓인다.
use gpui_kit::{
    AppContext, Bounds, Context, Div, DragMoveEvent, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Pixels, ScrollHandle, ScrollWheelEvent, StatefulInteractiveElement, Styled, canvas, div,
    linear_color_stop, linear_gradient, point, px,
};
use paddock_core::file_kind::FileKind;
use paddock_core::file_pane::tab_labels;
use paddock_core::image_view::Zoom as ImageZoom;
use paddock_core::layout_model::{Layout, Orientation};
use paddock_core::markdown_view::View;
use paddock_core::pane_columns::{
    Column, column_spans, columns_with_file, scroll_step_offset, strip_available_width, tab_columns,
};
use paddock_core::theme::{
    account_picker, branch_button, external_editor_button, image_view, markdown_view_actions, pdf_view, sidebar_toggle,
    split_buttons, tab, tab_detached, tab_overflow, text, waiting_button,
};

use crate::chrome::{unseen_dot, zpx};
use crate::icons::{Icon, icon};
use crate::look::{colors, scaled};
use crate::tab_drag::{DragFileTab, DragTab};
use crate::terminal::paint::hsla;
use crate::window_view::WorkWindow;
use crate::work::list_view::terminal_state;
use crate::work::menu_model::{MenuKind, row_label};
use crate::work::terminal_row::RowTarget;
use crate::workspace::TabRef;

/// 파일 칸의 탭 묶음이 쓰는 스크롤 상태 번호. 터미널 열의 번호(0부터)와 칸 위 탭 줄 번호(1000부터)와 겹치지 않는다.
const FILE_STRIP_KEY: usize = 2000;

/// 탭 줄이 쓸 본문의 크기(화면 크기 단위). 칸 위치와 탭 묶음의 가로 구간을 정하는 데 쓴다.
#[derive(Clone, Copy, Debug)]
pub struct StripGeometry {
    /// 터미널 배치가 차지하는 본문 폭(사이드바와 파일 칸을 뺀 것).
    pub width: f32,
    /// 탭 줄 아래 본문 높이.
    pub height: f32,
    /// 파일 칸이 차지하는 폭. 파일 칸이 없으면 0이다. 탭 줄은 `width + file_width` 전체에 걸쳐 놓인다.
    pub file_width: f32,
}

/// 탭 하나의 강조 상태.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TabLook {
    /// 포커스를 쥔 칸의 선택 탭.
    Focused,
    /// 포커스가 없는 칸의 선택 탭.
    Current,
    Inactive,
    /// 터미널이 다른 창에 있다. 비활성 탭 바탕에 흐린 글자로, 누르면 그 창이 앞으로 온다.
    Detached,
}

/// 탭에 보이는 이름. 작업 폴더 안에서는 사이드바 행과 같이 같은 이름에 `·2`가 붙는다.
fn tab_label(
    window_view: &WorkWindow,
    id: u32,
) -> String {
    let work = window_view.workspace.work();
    let name = window_view.workspace.name(id);
    let suffix = work
        .folder_of(id)
        .and_then(|folder| work.terminal_rows(folder).into_iter().find(|row| row.id == id))
        .map(|row| row.suffix)
        .unwrap_or_default();
    row_label(name, &suffix)
}

/// 터미널 탭의 도움말: `이름 · 프로그램 · 에이전트가 알린 상태`, 다른 창으로 옮긴 탭은 `이름 · Open in another window`.
/// 추정(Sent·Output·Quiet)은 목록 행에서만 보이고 탭에는 알린 상태만 나온다. 글의 규칙은 `agent_view::tab_tip`이 정한다.
fn tab_tip(
    window_view: &WorkWindow,
    id: u32,
    label: &str,
) -> String {
    let state = terminal_state(window_view, id);
    crate::agent_view::tab_tip(label, state.as_ref(), window_view.workspace.is_detached(id))
}

/// 탭 줄에 초점이 있을 때 고른 탭에 둘리는 초점 테두리. 탭 위에 겹쳐 그려 탭 크기를 바꾸지 않고 누름도 막지 않는다.
fn focus_outline() -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded_t(zpx(tab::RADIUS_TOP))
        .border_1()
        .border_color(hsla(colors().accent))
}

/// 탭 하나. 이름과 ×가 있고, 누르면 선택하거나(이름) 닫기 확인을 연다(×). `shrinks`면 줄 폭이 모자랄 때 최소 폭까지 줄어든다.
fn tab_item(
    window_view: &WorkWindow,
    id: u32,
    look: TabLook,
    shrinks: bool,
    cx: &mut Context<WorkWindow>,
) -> gpui_kit::Stateful<Div> {
    let palette = colors();
    let label = tab_label(window_view, id);
    let drag_label = label.clone();
    let tip = tab_tip(window_view, id, &label);
    let outlined = window_view.tab_bar_focused && look == TabLook::Focused;
    let (background, foreground) = match look {
        TabLook::Focused => (palette.tab_active_bg, palette.tab_active_fg),
        TabLook::Current => (palette.tab_active_bg, palette.fg),
        TabLook::Inactive | TabLook::Detached => (palette.tab_inactive_bg, palette.tab_inactive_fg),
    };
    let foreground =
        if look == TabLook::Detached { hsla(foreground).opacity(tab_detached::FG_ALPHA) } else { hsla(foreground) };
    let close = close_button(palette.fg_muted).on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
            // 탭 선택으로 번지지 않게 한다.
            cx.stop_propagation();
            this.request_close(id, window, cx);
        }),
    );
    let item = div()
        .id(("tab", id))
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .w(zpx(tab::WIDTH))
        .min_w(zpx(tab::MIN_WIDTH))
        .flex_shrink(if shrinks { 1.0 } else { 0.0 })
        .h(zpx(tab::HEIGHT))
        .pl(zpx(tab::TEXT_PADDING_LEFT))
        .pr(zpx(tab::PADDING_RIGHT))
        .rounded_t(zpx(tab::RADIUS_TOP))
        .bg(hsla(background))
        .text_color(foreground)
        .cursor_pointer()
        .tooltip(crate::usage::bar::tooltip(tip))
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .child(div().min_w_0().truncate().child(label))
                .children(window_view.done.is_unseen(id).then(unseen_dot)),
        )
        .child(close)
        .children(outlined.then(focus_outline))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                // 탭 줄 빈 자리가 아니므로 탭 줄 초점은 만들지 않는다. 더블클릭이면 이름 바꾸기 창이 열린다.
                cx.stop_propagation();
                this.click_row(RowTarget::Terminal(id), event.click_count, window, cx)
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.open_menu(MenuKind::Terminal(id), event.position, window, cx)
            }),
        );
    // 이 창의 탭은 끌 수 있다(칸 가장자리·탭 줄·창 밖에 놓기). 다른 창에 있는 흐린 탭은 끌지 않는다 — 누르면 그 창이 앞으로 온다.
    if look == TabLook::Detached {
        item
    } else {
        item.on_drag(DragTab::terminal(id, drag_label), |dragged, _offset, _window, cx| cx.new(|_| dragged.clone()))
            .on_drag_move(cx.listener(move |this, event: &DragMoveEvent<DragTab>, _window, cx| {
                this.tab_drag_over_tab(id, event, cx)
            }))
    }
}

/// 탭 닫기 단추: `tab::CLOSE_SIZE` 상자 안의 close 그림. 누름 처리는 호출자가 붙인다. 위에 올리면 바탕이 생기고 그림이 진해진다.
pub(crate) fn close_button(color: u32) -> Div {
    div()
        .group("tab-close")
        .flex_none()
        .w(zpx(tab::CLOSE_SIZE))
        .h(zpx(tab::CLOSE_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(zpx(tab::CLOSE_RADIUS))
        .cursor_pointer()
        .hover(|style| style.bg(hsla(colors().hover_bg)))
        .child(
            icon(Icon::Close, tab::ICON_SIZE, color)
                .group_hover("tab-close", |style| style.text_color(hsla(colors().fg_strong))),
        )
}

/// 저장하지 않은 변경이 있는 파일 탭의 표지: 닫기 단추 앞에 늘 보이는 작은 점.
pub(crate) fn unsaved_dot() -> Div {
    div()
        .flex_none()
        .w(zpx(tab::UNSAVED_DOT_SIZE))
        .h(zpx(tab::UNSAVED_DOT_SIZE))
        .mx(zpx(tab::UNSAVED_DOT_MARGIN_X))
        .rounded(zpx(tab::UNSAVED_DOT_SIZE / 2.0))
        .bg(hsla(colors().fg_strong))
}

/// 파일 탭 하나. 이름이 있고(파일 그림은 없다), 누르면 선택하고 ×는 닫는다(저장하지 않은 변경이 있으면 묻고 닫는다). 터미널 탭과 같은 폭·강조를 쓴다.
/// 저장하지 않은 파일은 이름 뒤 × 앞에 점이 늘 보인다.
fn file_tab_item(
    index: usize,
    label: String,
    look: TabLook,
    outlined: bool,
    unsaved: bool,
    shrinks: bool,
    cx: &mut Context<WorkWindow>,
) -> gpui_kit::Stateful<Div> {
    let palette = colors();
    let (background, foreground) = match look {
        TabLook::Focused => (palette.tab_active_bg, palette.tab_active_fg),
        TabLook::Current => (palette.tab_active_bg, palette.fg),
        TabLook::Inactive | TabLook::Detached => (palette.tab_inactive_bg, palette.tab_inactive_fg),
    };
    let close = close_button(palette.fg_muted).on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
            // 탭 선택으로 번지지 않게 한다.
            cx.stop_propagation();
            this.close_file_tab(index, window, cx);
        }),
    );
    let drag_label = label.clone();
    div()
        .id(("file-tab", index))
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .w(zpx(tab::WIDTH))
        .min_w(zpx(tab::MIN_WIDTH))
        .flex_shrink(if shrinks { 1.0 } else { 0.0 })
        .h(zpx(tab::HEIGHT))
        .pl(zpx(tab::TEXT_PADDING_LEFT))
        .pr(zpx(tab::PADDING_RIGHT))
        .rounded_t(zpx(tab::RADIUS_TOP))
        .bg(hsla(background))
        .text_color(hsla(foreground))
        .cursor_pointer()
        .child(div().min_w_0().truncate().child(label))
        .child(div().flex_none().flex().flex_row().items_center().children(unsaved.then(unsaved_dot)).child(close))
        .children(outlined.then(focus_outline))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.select_file_tab(index, window, cx)
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.open_menu(MenuKind::FileTab(index), event.position, window, cx)
            }),
        )
        // 파일 탭은 창 밖에 놓을 때만 새 창으로 뗀다(칸 가장자리·탭 줄에는 놓을 자리가 없다). 메뉴 `Move to New Window`도 같은 일을 한다.
        .on_drag(DragFileTab { index, label: drag_label }, |dragged, _offset, _window, cx| cx.new(|_| dragged.clone()))
}

/// 24×22 그림 단추(＋·‹·›·↗). 그림은 `tab::ICON_SIZE`다. 누름 처리는 호출자가 붙인다.
fn glyph_button(
    id: impl Into<gpui_kit::ElementId>,
    picture: Icon,
    width: f32,
    height: f32,
    radius: f32,
) -> gpui_kit::Stateful<Div> {
    div()
        .id(id)
        .group("tab-glyph-button")
        .flex_none()
        .w(zpx(width))
        .h(zpx(height))
        .flex()
        .items_center()
        .justify_center()
        .rounded(zpx(radius))
        .cursor_pointer()
        .hover(|style| style.bg(hsla(colors().hover_bg)))
        .child(
            icon(picture, tab::ICON_SIZE, colors().fg_muted)
                .group_hover("tab-glyph-button", |style| style.text_color(hsla(colors().fg_strong))),
        )
}

/// 새 터미널 ＋ 단추. 누르면 그 칸의 선택 탭을 고른 뒤 같은 자리에 새 터미널을 연다.
fn add_button(
    id: impl Into<gpui_kit::ElementId>,
    pane_current: Option<u32>,
    cx: &mut Context<WorkWindow>,
) -> gpui_kit::Stateful<Div> {
    glyph_button(id, Icon::Add, tab::ADD_WIDTH, tab::ADD_HEIGHT, tab::ADD_RADIUS)
        .mb(zpx(tab::ADD_MARGIN_BOTTOM))
        .tooltip(crate::usage::bar::tooltip("New terminal".to_string()))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if let Some(id) = pane_current {
                    this.select_tab(id, window, cx);
                }
                // 등록 계정이 있으면 일반/계정 터미널을 고르는 메뉴를, 없으면 바로 새 터미널을 연다.
                let place = this.workspace.new_place();
                this.open_new_terminal_menu(place, event.position, false, window, cx)
            }),
        )
}

/// 사이드바 접기 단추: 사이드바가 왼쪽에 있는 화면 모양 그림(layout-sidebar-left). 사이드바를 접은 동안은 사이드바 칸이 빈 그림(-off)이다.
fn sidebar_toggle_button(
    collapsed: bool,
    cx: &mut Context<WorkWindow>,
) -> gpui_kit::Stateful<Div> {
    let picture = if collapsed { Icon::LayoutSidebarLeftOff } else { Icon::LayoutSidebarLeft };
    div()
        .id("sidebar-toggle")
        .group("sidebar-toggle")
        .flex_none()
        .mx(zpx(sidebar_toggle::MARGIN_X))
        .w(zpx(sidebar_toggle::WIDTH))
        .h(zpx(sidebar_toggle::HEIGHT))
        .mb(zpx(tab::ADD_MARGIN_BOTTOM))
        .flex()
        .items_center()
        .justify_center()
        .rounded(zpx(sidebar_toggle::RADIUS))
        .cursor_pointer()
        .hover(|style| style.bg(hsla(colors().hover_bg)))
        .tooltip(crate::usage::bar::tooltip(if collapsed { "Show sidebar" } else { "Hide sidebar" }.to_string()))
        .child(
            icon(picture, sidebar_toggle::ICON_SIZE, colors().fg_muted)
                .group_hover("sidebar-toggle", |style| style.text_color(hsla(colors().fg_strong))),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _event: &MouseDownEvent, window, cx| this.toggle_sidebar(window, cx)),
        )
}

/// 계정 고르기: 계정 그림(account), 지금 터미널의 `도구 · 계정` 이름(없으면 `Accounts`), 아래 화살표(chevron-down). 누르면 같은 자리에 열 터미널을 고르는 메뉴가 열린다.
fn account_picker_button(
    window_view: &WorkWindow,
    cx: &mut Context<WorkWindow>,
) -> gpui_kit::Stateful<Div> {
    let palette = colors();
    div()
        .id("account-picker")
        .group("account-picker")
        .flex_none()
        .max_w(zpx(account_picker::MAX_WIDTH))
        .h(zpx(account_picker::HEIGHT))
        .mb(zpx(tab::ADD_MARGIN_BOTTOM))
        .px(zpx(account_picker::PADDING_X))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(account_picker::GAP))
        .rounded(zpx(account_picker::RADIUS))
        .text_size(zpx(account_picker::TEXT_SIZE))
        .text_color(hsla(palette.fg_muted))
        .cursor_pointer()
        .hover(|style| style.bg(hsla(colors().hover_bg)).text_color(hsla(colors().fg)))
        .tooltip(crate::usage::bar::tooltip("Open or switch account terminal".to_string()))
        .child(
            icon(Icon::Account, account_picker::ICON_SIZE, palette.fg_muted)
                .group_hover("account-picker", |style| style.text_color(hsla(colors().fg))),
        )
        .child(div().min_w_0().truncate().child(window_view.picker_label()))
        .child(
            icon(Icon::ChevronDown, account_picker::ICON_SIZE, palette.fg_muted)
                .group_hover("account-picker", |style| style.text_color(hsla(colors().fg))),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                this.open_account_picker(event.position, window, cx)
            }),
        )
}

/// 파일 탭이 활성일 때만 보이는 `Open in external editor` 단추(link-external). 누르면 그 파일을 바깥 편집기로 연다.
fn external_editor_action(cx: &mut Context<WorkWindow>) -> gpui_kit::Stateful<Div> {
    glyph_button(
        "external-editor",
        Icon::LinkExternal,
        external_editor_button::WIDTH,
        external_editor_button::HEIGHT,
        external_editor_button::RADIUS,
    )
    .mb(zpx(tab::ADD_MARGIN_BOTTOM))
    .tooltip(crate::usage::bar::tooltip("Open in external editor".to_string()))
    .on_mouse_down(
        MouseButton::Left,
        cx.listener(|this, _event: &MouseDownEvent, window, cx| this.open_active_file_externally(window, cx)),
    )
}

/// Markdown 탭이 활성일 때 보이는 `File`·`Preview`·`Both` 단추 묶음. 지금 보는 방식의 단추가 눌린 모양이다.
fn markdown_view_actions_row(
    current: View,
    cx: &mut Context<WorkWindow>,
) -> gpui_kit::Stateful<Div> {
    let palette = colors();
    let mut row = div()
        .id("markdown-view-actions")
        .flex_none()
        .self_center()
        .flex()
        .flex_row()
        .gap(zpx(markdown_view_actions::GAP))
        .mr(zpx(markdown_view_actions::MARGIN_RIGHT))
        .mb(zpx(tab::ADD_MARGIN_BOTTOM))
        .p(zpx(markdown_view_actions::PADDING))
        .border_1()
        .border_color(hsla(palette.border_subtle))
        .rounded(zpx(markdown_view_actions::RADIUS));
    for (index, view) in View::ALL.into_iter().enumerate() {
        let pressed = view == current;
        let button = div()
            .id(("markdown-view", index))
            .flex_none()
            .h(zpx(markdown_view_actions::BUTTON_HEIGHT))
            .px(zpx(markdown_view_actions::BUTTON_PADDING_X))
            .flex()
            .items_center()
            .rounded(zpx(markdown_view_actions::BUTTON_RADIUS))
            .text_size(zpx(markdown_view_actions::BUTTON_TEXT_SIZE))
            .text_color(hsla(if pressed { palette.fg_strong } else { palette.fg_muted }))
            .cursor_pointer()
            .hover(|style| style.bg(hsla(colors().hover_bg)).text_color(hsla(colors().fg_strong)))
            .child(view.label())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event: &MouseDownEvent, window, cx| this.set_markdown_view(view, window, cx)),
            );
        row = row.child(if pressed { button.bg(hsla(palette.selected_bg)) } else { button });
    }
    row
}

/// 이미지 탭이 활성일 때 보이는 `Fit`·`1:1` 단추 묶음. 지금 보는 방식의 단추가 눌린 모양이다(Markdown 보기 단추와 같은 모양).
fn image_zoom_actions_row(
    current: ImageZoom,
    cx: &mut Context<WorkWindow>,
) -> gpui_kit::Stateful<Div> {
    let palette = colors();
    let mut row = div()
        .id("image-zoom-actions")
        .flex_none()
        .self_center()
        .flex()
        .flex_row()
        .gap(zpx(markdown_view_actions::GAP))
        .mr(zpx(markdown_view_actions::MARGIN_RIGHT))
        .mb(zpx(tab::ADD_MARGIN_BOTTOM))
        .p(zpx(markdown_view_actions::PADDING))
        .border_1()
        .border_color(hsla(palette.border_subtle))
        .rounded(zpx(markdown_view_actions::RADIUS));
    for (index, (zoom, label)) in [(ImageZoom::Fit, "Fit"), (ImageZoom::Actual, "1:1")].into_iter().enumerate() {
        let pressed = zoom == current;
        let button = div()
            .id(("image-zoom", index))
            .flex_none()
            .h(zpx(markdown_view_actions::BUTTON_HEIGHT))
            .px(zpx(markdown_view_actions::BUTTON_PADDING_X))
            .flex()
            .items_center()
            .rounded(zpx(markdown_view_actions::BUTTON_RADIUS))
            .text_size(zpx(markdown_view_actions::BUTTON_TEXT_SIZE))
            .text_color(hsla(if pressed { palette.fg_strong } else { palette.fg_muted }))
            .cursor_pointer()
            .hover(|style| style.bg(hsla(colors().hover_bg)).text_color(hsla(colors().fg_strong)))
            .child(label)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event: &MouseDownEvent, window, cx| this.set_image_zoom(zoom, window, cx)),
            );
        row = row.child(if pressed { button.bg(hsla(palette.selected_bg)) } else { button });
    }
    row
}

/// PDF 탭이 활성일 때 보이는 zoom-out·zoom-in 배율 단추와 `Open with default app`.
fn pdf_actions_row(
    is_fit: bool,
    cx: &mut Context<WorkWindow>,
) -> gpui_kit::Stateful<Div> {
    let zoom_button = |id: &'static str, picture: Icon| {
        glyph_button(
            id,
            picture,
            pdf_view::ZOOM_BUTTON_WIDTH,
            pdf_view::ZOOM_BUTTON_HEIGHT,
            pdf_view::ZOOM_BUTTON_RADIUS,
        )
    };
    div()
        .id("pdf-actions")
        .flex_none()
        .flex()
        .flex_row()
        .items_end()
        .gap(zpx(split_buttons::GAP))
        .mb(zpx(tab::ADD_MARGIN_BOTTOM))
        .child(
            zoom_button("pdf-zoom-out", Icon::ZoomOut)
                .tooltip(crate::usage::bar::tooltip("Zoom out".to_string()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseDownEvent, window, cx| this.zoom_pdf(Some(false), window, cx)),
                ),
        )
        .child(
            zoom_button("pdf-zoom-in", Icon::ZoomIn)
                .tooltip(crate::usage::bar::tooltip("Zoom in".to_string()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseDownEvent, window, cx| this.zoom_pdf(Some(true), window, cx)),
                ),
        )
        .child({
            let fit = div()
                .id("pdf-zoom-fit")
                .flex_none()
                .h(zpx(pdf_view::OPEN_BUTTON_HEIGHT))
                .px(zpx(pdf_view::OPEN_BUTTON_PADDING_X))
                .flex()
                .items_center()
                .rounded(zpx(pdf_view::OPEN_BUTTON_RADIUS))
                .text_size(zpx(pdf_view::OPEN_BUTTON_TEXT_SIZE))
                .text_color(hsla(if is_fit { colors().fg_strong } else { colors().fg_muted }))
                .cursor_pointer()
                .hover(|style| style.bg(hsla(colors().hover_bg)).text_color(hsla(colors().fg_strong)))
                .child("Fit")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseDownEvent, window, cx| this.zoom_pdf(None, window, cx)),
                );
            // 칸 폭 맞춤 상태이면 눌린 모양(이미지 Fit·1:1 단추와 같은 배경)이다.
            if is_fit { fit.bg(hsla(colors().selected_bg)) } else { fit }
        })
        .child(
            div()
                .id("pdf-open-default")
                .flex_none()
                .h(zpx(pdf_view::OPEN_BUTTON_HEIGHT))
                .px(zpx(pdf_view::OPEN_BUTTON_PADDING_X))
                .flex()
                .items_center()
                .rounded(zpx(pdf_view::OPEN_BUTTON_RADIUS))
                .text_size(zpx(pdf_view::OPEN_BUTTON_TEXT_SIZE))
                .text_color(hsla(colors().fg_muted))
                .cursor_pointer()
                .hover(|style| style.bg(hsla(colors().hover_bg)).text_color(hsla(colors().fg_strong)))
                .child("Open with default app")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                        this.open_active_file_with_default_app(window, cx)
                    }),
                ),
        )
}

/// 지금 보는 폴더의 Git 브랜치 이름을 보이는 단추. 누르면 로컬 가지 목록 메뉴가 열려 다른 가지로 전환하거나 새 가지를 만든다.
fn branch_label_button(
    label: String,
    cx: &mut Context<WorkWindow>,
) -> gpui_kit::Stateful<Div> {
    let palette = colors();
    div()
        .id("branch-button")
        .group("branch-button")
        .flex_none()
        .max_w(zpx(branch_button::MAX_WIDTH))
        .h(zpx(branch_button::HEIGHT))
        .mb(zpx(tab::ADD_MARGIN_BOTTOM))
        // 계정 고르기와 붙어 놓이도록 가운데 줄 간격(`split_buttons::GAP`)만큼 왼쪽으로 당긴다.
        .ml(zpx(-split_buttons::GAP))
        .mr(zpx(branch_button::MARGIN_RIGHT))
        .px(zpx(branch_button::PADDING_X))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(branch_button::GAP))
        .rounded(zpx(branch_button::RADIUS))
        .text_size(zpx(branch_button::TEXT_SIZE))
        .text_color(hsla(palette.fg_muted))
        .cursor_pointer()
        .hover(|style| style.bg(hsla(colors().hover_bg)).text_color(hsla(colors().fg_strong)))
        .tooltip(crate::usage::bar::tooltip("Switch Git branch".to_string()))
        .child(
            icon(Icon::GitBranch, branch_button::ICON_SIZE, palette.fg_muted)
                .group_hover("branch-button", |style| style.text_color(hsla(colors().fg_strong))),
        )
        .child(div().min_w_0().truncate().child(label))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, window, cx| this.open_branch_menu(event.position, window, cx)),
        )
}

/// 칸 나누기 단추: 가로면 옆 칸(split-horizontal), 세로면 아래 칸(split-vertical)을 연다.
fn split_button(
    id: &'static str,
    orientation: Orientation,
    cx: &mut Context<WorkWindow>,
) -> gpui_kit::Stateful<Div> {
    let (picture, tip) = match orientation {
        Orientation::Horizontal => (Icon::SplitHorizontal, "Split right"),
        Orientation::Vertical => (Icon::SplitVertical, "Split down"),
    };
    div()
        .id(id)
        .group(id)
        .flex_none()
        .w(zpx(split_buttons::WIDTH))
        .h(zpx(split_buttons::HEIGHT))
        .mb(zpx(tab::ADD_MARGIN_BOTTOM))
        .flex()
        .items_center()
        .justify_center()
        .rounded(zpx(split_buttons::RADIUS))
        .cursor_pointer()
        .hover(|style| style.bg(hsla(colors().hover_bg)))
        .tooltip(crate::usage::bar::tooltip(tip.to_string()))
        .child(
            icon(picture, split_buttons::ICON_SIZE, colors().fg_muted)
                .group_hover(id, |style| style.text_color(hsla(colors().fg_strong))),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _event: &MouseDownEvent, window, cx| this.split_selected(orientation, window, cx)),
        )
}

/// 탭 묶음 하나(열 하나, 또는 한 칸 위의 탭 줄)에서 스크롤 상태가 알려 주는 넘침 모양.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OverflowLook {
    /// 왼쪽에 가려진 탭이 있다.
    pub hidden_left: bool,
    /// 오른쪽에 가려진 탭이 있다.
    pub hidden_right: bool,
}

/// 스크롤 상자의 위치로 넘침 모양을 읽는다. 아직 배치되지 않은 상자(크기 0)는 넘치지 않은 것으로 본다.
pub fn overflow_look(handle: &ScrollHandle) -> OverflowLook {
    let max = f32::from(handle.max_offset().x);
    let offset = f32::from(handle.offset().x);
    OverflowLook { hidden_left: max > 0.5 && offset < -0.5, hidden_right: max > 0.5 && max + offset > 0.5 }
}

/// 가려진 쪽 탭 중 읽지 않은 완료가 있는 탭이 있는지. `tabs`는 상자 안 탭 순서다(파일 탭에는 완료 알림이 없다).
fn hidden_has_unseen(
    window_view: &WorkWindow,
    handle: &ScrollHandle,
    tabs: &[TabRef],
    right: bool,
) -> bool {
    let viewport = handle.bounds();
    tabs.iter().enumerate().any(|(index, tab)| {
        matches!(tab, TabRef::Terminal(id) if window_view.done.is_unseen(*id))
            && handle
                .bounds_for_item(index)
                .is_some_and(|item| if right { item.right() > viewport.right() } else { item.left() < viewport.left() })
    })
}

/// 가로로 스크롤되는 탭 묶음과 그 끝의 흐림·넘김 단추. `tabs`는 (탭, 강조) 순서다.
fn scrolling_tabs(
    window_view: &WorkWindow,
    key: usize,
    handle: &ScrollHandle,
    tabs: &[(TabRef, TabLook)],
    shrinks: bool,
    cx: &mut Context<WorkWindow>,
) -> Div {
    let look = overflow_look(handle);
    let ids: Vec<TabRef> = tabs.iter().map(|(tab, _)| *tab).collect();
    // 키보드로 탭을 옮긴 직후에는 활성 탭이 가려져 있어도 보이는 곳으로 스크롤한다. 그 밖의 다시 그리기는 스크롤을 건드리지 않는다.
    if window_view.reveal_pending()
        && let Some(index) = tabs.iter().position(|(tab, _)| window_view.is_active_tab(*tab))
    {
        handle.scroll_to_item(index);
    }
    let mut list = div()
        .id(("tab-list", key))
        .flex()
        .flex_row()
        .items_end()
        .gap(zpx(tab::GAP))
        .min_w_0()
        .overflow_x_scroll()
        .on_scroll_wheel(cx.listener(|this, _event: &ScrollWheelEvent, _window, _cx| this.cancel_reveal()))
        .track_scroll(handle);
    for (tab, tab_look) in tabs {
        list = match tab {
            TabRef::Terminal(id) => list.child(tab_item(window_view, *id, *tab_look, shrinks, cx)),
            TabRef::File(index) => {
                let label = window_view
                    .workspace
                    .file_pane()
                    .and_then(|pane| tab_labels(pane).into_iter().nth(*index))
                    .unwrap_or_default();
                let outlined = window_view.tab_bar_focused && *tab_look == TabLook::Focused;
                let unsaved = window_view
                    .workspace
                    .file_pane()
                    .and_then(|pane| pane.tabs.get(*index))
                    .is_some_and(|tab| window_view.unsaved.contains(&tab.key()));
                list.child(file_tab_item(*index, label, *tab_look, outlined, unsaved, shrinks, cx))
            }
        };
    }
    let solid = hsla(window_view.tab_bar_background());
    let clear = solid.opacity(0.0);
    let fade = |at_right: bool| {
        let (from, to) = if at_right { (clear, solid) } else { (solid, clear) };
        let edge = div().absolute().top_0().bottom_0().w(zpx(tab_overflow::FADE_WIDTH)).bg(linear_gradient(
            90.0,
            linear_color_stop(from, 0.0),
            linear_color_stop(to, 1.0),
        ));
        if at_right { edge.right_0() } else { edge.left_0() }
    };
    let scroller = |at_right: bool, id: &'static str, picture: Icon| {
        let handle = handle.clone();
        let marked = hidden_has_unseen(window_view, &handle, &ids, at_right);
        let button = glyph_button(
            (id, key),
            picture,
            tab_overflow::BUTTON_SIZE,
            tab_overflow::BUTTON_SIZE,
            tab_overflow::BUTTON_RADIUS,
        )
        .relative()
        .mb(zpx(tab::ADD_MARGIN_BOTTOM))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _event: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.scroll_tabs(&handle, at_right);
                cx.notify();
            }),
        );
        button.children(marked.then(|| {
            div()
                .absolute()
                .top(zpx(tab_overflow::MARK_OFFSET))
                .right(zpx(tab_overflow::MARK_OFFSET))
                .w(zpx(tab_overflow::MARK_SIZE))
                .h(zpx(tab_overflow::MARK_SIZE))
                .rounded(zpx(tab_overflow::MARK_SIZE / 2.0))
                .bg(hsla(colors().accent))
        }))
    };
    div()
        .flex()
        .flex_row()
        .items_end()
        .min_w_0()
        .children(look.hidden_left.then(|| scroller(false, "tab-scroll-left", Icon::ChevronLeft)))
        .child(
            div()
                .relative()
                .flex()
                .flex_row()
                .min_w_0()
                .child(list)
                .children(look.hidden_left.then(|| fade(false)))
                .children(look.hidden_right.then(|| fade(true))),
        )
        .children(look.hidden_right.then(|| scroller(true, "tab-scroll-right", Icon::ChevronRight)))
}

/// 칸에서 선택된 터미널이 `focused`인지에 따라 칸의 탭들의 강조를 정한다.
fn pane_tab_looks(
    tabs: &[u32],
    current: u32,
    focused: Option<u32>,
) -> Vec<(TabRef, TabLook)> {
    tabs.iter()
        .map(|id| {
            let look = if *id != current {
                TabLook::Inactive
            } else if focused == Some(*id) {
                TabLook::Focused
            } else {
                TabLook::Current
            };
            (TabRef::Terminal(*id), look)
        })
        .collect()
}

/// 파일 칸의 탭들의 강조: 선택한 탭이 활성이면 `Focused`, 다른 칸이 활성이면 `Current`.
fn file_tab_looks(
    n_tabs: usize,
    selected: usize,
    active: bool,
) -> Vec<(TabRef, TabLook)> {
    (0..n_tabs)
        .map(|index| {
            let look = match (index == selected, active) {
                (false, _) => TabLook::Inactive,
                (true, true) => TabLook::Focused,
                (true, false) => TabLook::Current,
            };
            (TabRef::File(index), look)
        })
        .collect()
}

/// 칸의 선택된 탭 번호(칸이 비어 있으면 None).
fn current_of(
    tabs: &[u32],
    selected: usize,
) -> Option<u32> {
    tabs.get(selected.min(tabs.len().saturating_sub(1))).copied()
}

/// 위아래로 쌓인 열에서 맨 위가 아닌 칸이 자기 위에 두는 탭 줄. 칸의 탭과 ＋만 있다.
pub fn pane_tab_row(
    window_view: &WorkWindow,
    key: usize,
    tabs: &[u32],
    selected: usize,
    cx: &mut Context<WorkWindow>,
) -> Div {
    let palette = colors();
    let current = current_of(tabs, selected);
    let looks = pane_tab_looks(tabs, current.unwrap_or(0), window_view.focused_terminal());
    let handle = window_view.tab_scroll(key);
    div()
        .flex()
        .flex_row()
        .items_end()
        .flex_none()
        .h(zpx(tab::BAR_HEIGHT))
        .w_full()
        .pl(zpx(tab::BAR_PADDING_LEFT))
        .gap(zpx(tab::GAP))
        .border_b_1()
        .border_color(hsla(palette.border))
        .bg(hsla(palette.tab_bar_bg))
        .text_size(zpx(text::SMALL))
        .child(scrolling_tabs(window_view, key, &handle, &looks, true, cx))
        .child(add_button(("pane-add", key), current, cx))
}

/// 탭 줄을 만든다. 맨 왼쪽은 사이드바 접기 단추이고, 탭은 칸 열마다 그 열의 구간에 놓이며, 맨 오른쪽은 칸 나누기 단추 둘이다.
pub fn tab_bar(
    window_view: &WorkWindow,
    geometry: StripGeometry,
    layout: Option<&Layout>,
    cx: &mut Context<WorkWindow>,
) -> impl IntoElement {
    let palette = colors();
    let focused = window_view.focused_terminal();
    let file_pane = window_view.workspace.file_pane();
    let file_active = window_view.file_active();
    let strip_left = scaled(tab::BAR_PADDING_LEFT + sidebar_toggle::WIDTH + 2.0 * sidebar_toggle::MARGIN_X);
    // 계정 고르기는 이름 길이에 따라 폭이 달라, 오른쪽 단추 묶음이 그리는 동안 잰 실제 폭만큼만 비운다.
    // 최대 폭은 아직 재지 못한 첫 그리기에서만 쓰고, 그 안에서 이름이 줄어든다.
    let selected_kind = if file_active { window_view.selected_file_kind() } else { None };
    // 바깥 텍스트 편집기 단추는 글자로 읽는 종류(텍스트·Markdown·변경 비교)에서만 보인다.
    let editor_active = selected_kind.is_some_and(FileKind::opens_in_text_editor);
    let editor_button_width = if editor_active { external_editor_button::WIDTH + split_buttons::GAP } else { 0.0 };
    let view_actions_width = match selected_kind {
        Some(FileKind::Markdown) => markdown_view_actions::RESERVED_WIDTH + split_buttons::GAP,
        Some(FileKind::Pdf) => pdf_view::ACTIONS_RESERVED_WIDTH + split_buttons::GAP,
        Some(FileKind::Image | FileKind::Svg) => image_view::ACTIONS_RESERVED_WIDTH + split_buttons::GAP,
        _ => 0.0,
    };
    let branch = window_view.git.branch_label();
    let branch_width = if branch.is_some() { branch_button::MAX_WIDTH + branch_button::MARGIN_RIGHT } else { 0.0 };
    let right_reserved_width = scaled(
        account_picker::MAX_WIDTH
            + split_buttons::GAP
            + 2.0 * split_buttons::WIDTH
            + split_buttons::GAP
            + split_buttons::PADDING_RIGHT
            + editor_button_width
            + view_actions_width
            + branch_width
            + split_buttons::GAP
            + waiting_button::RESERVED_WIDTH,
    );
    // 창이 좁아도 탭 하나(최소 폭)와 ＋ 단추는 놓일 폭을 남긴다. 0으로 줄면 탭 이름이 통째로 사라진다.
    let strip_floor = scaled(tab::MIN_WIDTH + tab::GAP + tab::ADD_WIDTH);
    let strip_width = strip_available_width(
        geometry.width + geometry.file_width,
        strip_left,
        window_view.right_buttons_width.get(),
        right_reserved_width,
        strip_floor,
    );
    let right_buttons_width = window_view.right_buttons_width.clone();
    // 다른 창에 있는 탭: 칸이 하나뿐인 줄의 끝에 흐린 탭으로 남는다(칸을 나눈 줄에서는 빠진다).
    let faded: Vec<(TabRef, TabLook)> = window_view
        .workspace
        .strip_columns(geometry.width, geometry.height)
        .last()
        .map(|column| {
            column
                .iter()
                .filter(|(_, detached)| *detached)
                .map(|(id, _)| (TabRef::Terminal(*id), TabLook::Detached))
                .collect()
        })
        .unwrap_or_default();
    // 탭 줄 빈 자리를 누르면 초점이 생겨 ←·→·Home·End로 탭을 고른다. 탭·단추는 누름을 막아 초점을 만들지 않고, 줄 밖을 누르면 초점이 풀린다.
    let mut strip = div()
        .id("tab-strip")
        .relative()
        .flex_1()
        .h_full()
        .min_w_0()
        .overflow_hidden()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _event: &MouseDownEvent, _window, cx| this.focus_tab_bar(cx)),
        )
        .on_mouse_down_out(cx.listener(|this, _event: &MouseDownEvent, _window, cx| this.leave_tab_bar(cx)));
    if let Some(layout) = layout {
        let boxes = layout.pane_boxes(geometry.width, geometry.height);
        let columns = tab_columns(layout, geometry.width, geometry.height);
        let generic: Vec<Column<usize>> =
            columns.iter().map(|column| Column { left: column.left, keys: column.panes.clone() }).collect();
        // 파일 칸이 있으면 터미널 배치 오른쪽의 마지막 열이다. 터미널 열들은 파일 칸이 시작하는 곳에서 끝난다.
        let all = match file_pane {
            Some(_) => columns_with_file(&generic, usize::MAX, geometry.width),
            None => generic,
        };
        // 나눈 칸마다 줄어든 탭 하나와 ＋ 단추가 놓일 폭은 남긴다(오른쪽 단추에 가린 오른쪽 칸도).
        let spans = column_spans(&all, strip_left, strip_width, strip_floor);
        let shrinks = columns.len() > 1 || file_pane.is_some();
        if let (Some(pane), Some(span)) = (file_pane, spans.get(columns.len())) {
            let looks = file_tab_looks(pane.tabs.len(), pane.selected, file_active);
            let handle = window_view.tab_scroll(FILE_STRIP_KEY);
            strip = strip.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(span.left))
                    .w(px(span.width))
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap(zpx(tab::GAP))
                    .child(scrolling_tabs(window_view, FILE_STRIP_KEY, &handle, &looks, true, cx)),
            );
        }
        for (index, (column, span)) in columns.iter().zip(spans).enumerate() {
            let Some(top) = column.panes.first().and_then(|pane| boxes.get(*pane)) else { continue };
            let current = current_of(&top.tabs, top.selected);
            let mut looks = pane_tab_looks(&top.tabs, current.unwrap_or(0), focused);
            if index + 1 == columns.len() {
                looks.extend(faded.iter().copied());
            }
            let handle = window_view.tab_scroll(index);
            // 칸이 하나여도 구간이 탭 하나와 ＋ 단추보다 좁으면 탭이 줄어들게 한다. 줄지 않으면 하나뿐인 탭이 잘려 넘침 단추(›)만 남는다.
            let narrow = span.width < scaled(tab::WIDTH + tab::GAP + tab::ADD_WIDTH);
            strip = strip.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(span.left))
                    .w(px(span.width))
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap(zpx(tab::GAP))
                    .child(scrolling_tabs(window_view, index, &handle, &looks, shrinks || narrow, cx))
                    .child(add_button(("tab-add", index), current, cx)),
            );
        }
    } else {
        // 보일 칸이 없다: 묶음의 탭이 모두 다른 창에 있거나 탭이 하나도 없다.
        let handle = window_view.tab_scroll(0);
        strip = strip.child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(px(strip_width))
                .flex()
                .flex_row()
                .items_end()
                .gap(zpx(tab::GAP))
                .child(scrolling_tabs(window_view, 0, &handle, &faded, false, cx))
                .child(add_button(("tab-add", 0_usize), None, cx)),
        );
    }
    div()
        .flex()
        .flex_row()
        .items_end()
        .flex_none()
        .h(zpx(tab::BAR_HEIGHT))
        .w_full()
        .pl(zpx(tab::BAR_PADDING_LEFT))
        .border_b_1()
        .border_color(hsla(palette.border))
        .bg(hsla(window_view.tab_bar_background()))
        .text_size(zpx(text::SMALL))
        .child(sidebar_toggle_button(window_view.workspace.sidebar_collapsed(), cx))
        .child(strip)
        .child(
            div()
                .flex_none()
                .relative()
                .flex()
                .flex_row()
                .items_end()
                .gap(zpx(split_buttons::GAP))
                .pr(zpx(split_buttons::PADDING_RIGHT))
                // 단추 묶음이 실제로 차지한 폭을 재어 다음 그리기의 탭 줄 폭 계산에 쓴다. 폭이 달라졌을 때만 다음 프레임에 한 번 더 그리게 한다.
                .child(
                    canvas(
                        |bounds, _window, _cx| bounds,
                        move |_bounds, bounds: Bounds<Pixels>, window, _cx| {
                            let width = f32::from(bounds.size.width);
                            let is_changed =
                                right_buttons_width.get().is_none_or(|stored| (stored - width).abs() > 0.5);
                            if is_changed {
                                right_buttons_width.set(Some(width));
                                window.request_animation_frame();
                            }
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
                .children(
                    window_view
                        .selected_pdf_is_fit(cx)
                        .filter(|_| file_active)
                        .map(|is_fit| pdf_actions_row(is_fit, cx)),
                )
                .children(
                    window_view
                        .selected_image_zoom(cx)
                        .filter(|_| file_active)
                        .map(|zoom| image_zoom_actions_row(zoom, cx)),
                )
                .children(editor_active.then(|| external_editor_action(cx)))
                .children(crate::another_ai::tab_button::back_button(window_view, cx))
                .children(crate::another_ai::tab_button::held_buttons(window_view, cx))
                .children(crate::another_ai::tab_button::watchdog_buttons(window_view, cx))
                .children(crate::another_ai::tab_button::use_another_ai_button(window_view, cx))
                .child(account_picker_button(window_view, cx))
                // 계정 → Markdown 보기 → 가지 → 아래 → 옆 순서(Electron과 같다).
                .children(
                    window_view
                        .selected_markdown_view()
                        .filter(|_| file_active)
                        .map(|view| markdown_view_actions_row(view, cx)),
                )
                .children(branch.map(|label| branch_label_button(label, cx)))
                .child(split_button("split-down", Orientation::Vertical, cx))
                .child(split_button("split-right", Orientation::Horizontal, cx))
                .child(crate::waiting_flow::waiting_button_view(window_view, geometry.width + geometry.file_width, cx)),
        )
}

/// 스크롤 상자를 `toward_right` 쪽으로 한 걸음 옮긴다.
pub fn scroll_by_step(
    handle: &ScrollHandle,
    toward_right: bool,
) {
    let step = scaled(tab_overflow::SCROLL_STEP);
    let x = scroll_step_offset(f32::from(handle.offset().x), f32::from(handle.max_offset().x), step, toward_right);
    handle.set_offset(point(px(x), px(0.0)));
}
