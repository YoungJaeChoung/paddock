//! Work 목록의 작업 폴더 행: 펼침 표지·폴더 그림·이름·`>_ N`과, 마우스를 올렸을 때 나오는 ＋·⋯ 단추.
use gpui_kit::{
    Context, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement,
    StatefulInteractiveElement, Styled, div,
};
use paddock_core::theme::{folder_row as size, sidebar, text};
use paddock_core::work_model::NewPlace;

use super::menu_model::{MenuKind, count_label};
use crate::chrome::{unseen_dot, zpx};
use crate::icons::{Icon, icon};
use crate::look::colors;
use crate::terminal::paint::hsla;
use crate::window_view::WorkWindow;

/// 행 하나를 그리는 데 필요한 값.
pub struct FolderRowSpec {
    pub index: usize,
    pub key: String,
    /// 목록에 보이는 이름(사용자가 바꾼 이름, 홈이면 `~`, 아니면 폴더 이름).
    pub name: String,
    pub expanded: bool,
    pub n_terminals: usize,
    /// 선택한 터미널이 이 폴더에 있다.
    pub current: bool,
    pub unseen: bool,
    /// 마우스를 올리면 뜨는 설명(경로·읽지 않은 알림·입력을 기다리는 에이전트 수).
    pub tip: String,
    /// 저장소 묶음 행 아래의 폴더라 한 단계 더 들여 쓴다.
    pub nested: bool,
}

/// 닫힌(또는 열린) 폴더 선 그림을 `ICON_BOX` 상자 가운데에 놓는다. 색은 `color`다.
pub(crate) fn folder_glyph(
    color: u32,
    open: bool,
) -> impl IntoElement {
    let kind = if open { Icon::FolderOpen } else { Icon::Folder };
    div().flex_none().w(zpx(size::ICON_BOX)).h(zpx(size::ICON_BOX)).flex().items_center().justify_center().child(icon(
        kind,
        size::ICON_SIZE,
        color,
    ))
}

/// 접힘이면 오른쪽, 펼침이면 아래를 가리키는 셰브론을 `ICON_BOX` 폭 상자 가운데에 놓는다. 색은 `color`다.
/// `hover_group`이 있으면 그 그룹(행)에 마우스를 올렸을 때 셰브론이 `fg_strong`으로 진해진다.
pub(crate) fn chevron_glyph(
    expanded: bool,
    color: u32,
    hover_group: Option<&'static str>,
) -> impl IntoElement {
    let kind = if expanded { Icon::ChevronDown } else { Icon::ChevronRight };
    let mut chevron = icon(kind, size::CHEVRON_SIZE, color);
    if let Some(group) = hover_group {
        chevron = chevron.group_hover(group, |style| style.text_color(hsla(colors().fg_strong)));
    }
    div().flex_none().w(zpx(size::ICON_BOX)).flex().items_center().justify_center().child(chevron)
}

/// 호버 때 보이는 20×20 단추.
fn action_button(label: &'static str) -> gpui_kit::Div {
    div()
        .flex_none()
        .w(zpx(size::ACTION_SIZE))
        .h(zpx(size::ACTION_SIZE))
        .ml(zpx(size::ACTION_MARGIN_LEFT))
        .flex()
        .items_center()
        .justify_center()
        .rounded(zpx(sidebar::ACTION_RADIUS))
        .text_size(zpx(text::SMALL))
        .text_color(hsla(colors().fg_muted))
        .hover(|style| style.bg(hsla(colors().hover_bg)).text_color(hsla(colors().fg_strong)))
        .child(label)
}

/// 작업 폴더 행을 만든다. 행을 누르면 접고 펼치며, 오른쪽 누름과 ⋯는 폴더 메뉴, ＋는 그 폴더에 새 터미널을 연다.
pub fn folder_row(
    spec: FolderRowSpec,
    cx: &mut Context<WorkWindow>,
) -> impl IntoElement {
    let palette = colors();
    let (background, foreground, weight, count_color) = if spec.current {
        (palette.current_bg, palette.fg_strong, FontWeight::SEMIBOLD, palette.fg)
    } else {
        (palette.sidebar_bg, palette.fg, FontWeight::NORMAL, palette.fg_muted)
    };
    let (toggle_key, menu_key, add_key, more_key) =
        (spec.key.clone(), spec.key.clone(), spec.key.clone(), spec.key.clone());
    div()
        .id(("work-folder-row", spec.index))
        .group("work-folder-row")
        .h(zpx(sidebar::ROW_HEIGHT))
        .pl(zpx(size::PADDING_LEFT + if spec.nested { size::REPO_MEMBER_INDENT } else { 0.0 }))
        .pr(zpx(sidebar::ROW_PADDING_RIGHT))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(size::GAP))
        .cursor_pointer()
        .bg(hsla(background))
        .text_color(hsla(foreground))
        .text_size(zpx(text::UI))
        .font_weight(weight)
        .hover(move |style| if spec.current { style } else { style.bg(hsla(colors().hover_bg)) })
        .tooltip(crate::usage::bar::tooltip(spec.tip))
        .child(chevron_glyph(spec.expanded, palette.fg, None))
        .child(folder_glyph(foreground, spec.expanded))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .child(div().min_w_0().truncate().child(spec.name))
                .children(spec.unseen.then(unseen_dot)),
        )
        .child(
            div()
                .flex_none()
                .text_size(zpx(text::SMALL))
                .font_weight(FontWeight::NORMAL)
                .text_color(hsla(count_color))
                .child(count_label(spec.n_terminals)),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .flex_row()
                .opacity(0.0)
                .group_hover("work-folder-row", |style| style.opacity(1.0))
                .child(action_button("+").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_new_terminal_menu(
                            NewPlace::Folder(add_key.clone()),
                            event.position,
                            false,
                            window,
                            cx,
                        );
                    }),
                ))
                .child(action_button("\u{22ef}").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_menu(MenuKind::Folder(more_key.clone()), event.position, window, cx);
                    }),
                )),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _event: &MouseDownEvent, window, cx| this.toggle_folder(&toggle_key, window, cx)),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.open_menu(MenuKind::Folder(menu_key.clone()), event.position, window, cx);
            }),
        )
}
