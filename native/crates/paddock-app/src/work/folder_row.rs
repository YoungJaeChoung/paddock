//! Work 목록의 작업 폴더 행: 펼침 표지·폴더 그림·이름·`›_ N`과, 마우스를 올렸을 때 나오는 add(＋)·ellipsis(⋯) 단추.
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

/// 행 앞에 놓는 그림(폴더·파일·저장소)을 `ICON_BOX` 상자 가운데에 놓는다. 색은 `color`다.
pub(crate) fn icon_glyph(
    picture: Icon,
    color: u32,
) -> impl IntoElement {
    div().flex_none().w(zpx(size::ICON_BOX)).h(zpx(size::ICON_BOX)).flex().items_center().justify_center().child(icon(
        picture,
        size::ICON_SIZE,
        color,
    ))
}

/// 닫힌(또는 열린) 폴더 그림을 `ICON_BOX` 상자 가운데에 놓는다. 색은 `color`다.
pub(crate) fn folder_glyph(
    color: u32,
    open: bool,
) -> impl IntoElement {
    icon_glyph(if open { Icon::FolderOpened } else { Icon::Folder }, color)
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

/// 호버 때 보이는 20×20 단추. `group`은 이 단추를 올렸을 때 그림 색을 바꾸는 데 쓰는 이름이다.
fn action_button(
    picture: Icon,
    group: &'static str,
) -> gpui_kit::Div {
    div()
        .group(group)
        .flex_none()
        .w(zpx(size::ACTION_SIZE))
        .h(zpx(size::ACTION_SIZE))
        .ml(zpx(size::ACTION_MARGIN_LEFT))
        .flex()
        .items_center()
        .justify_center()
        .rounded(zpx(sidebar::ACTION_RADIUS))
        .hover(|style| style.bg(hsla(colors().hover_bg)))
        .child(
            icon(picture, size::ICON_SIZE, colors().fg_muted)
                .group_hover(group, |style| style.text_color(hsla(colors().fg_strong))),
        )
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
                // 배치를 바꾸는 호버 기억을 프레임 사이에 이어 가도록, 배치 호버를 가진 바깥 상자에 행마다 겹치지 않는 id를 둔다.
                .id(("work-folder-actions", spec.index))
                .flex_none()
                .flex()
                .flex_row()
                // 평소에는 자리를 차지하지 않아(absolute·invisible) 개수 글자가 오른쪽 끝에 붙고, 행에 마우스를 올리면 나타나며 개수 글자를 왼쪽으로 민다.
                // 호버로 display를 바꾸면 안 된다: 그리기 준비와 그리기의 호버 판정이 어긋나면 준비 안 된 자식을 그리다 패닉한다.
                // 평소에도 오른쪽 안쪽 여백 자리에 둔다: 배치 계산 때와 그릴 때의 호버 판정이 달라도 단추가 오른쪽에 그려진다.
                // 배치는 늘 그려지는 바깥 상자에, 숨김·보임은 안쪽 상자에 건다: 숨긴 요소는 호버 기억을 고치는 처리기를 달지 않아,
                // 한 상자에 같이 걸면 메뉴를 쓴 뒤 개수 글자가 왼쪽으로 밀린 채 남는다.
                .absolute()
                .right(zpx(sidebar::ROW_PADDING_RIGHT))
                .group_hover("work-folder-row", |style| style.relative().right_0())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .invisible()
                        .group_hover("work-folder-row", |style| style.visible())
                        .child(action_button(Icon::Add, "work-folder-add").on_mouse_down(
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
                        .child(action_button(Icon::Ellipsis, "work-folder-more").on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.open_menu(MenuKind::Folder(more_key.clone()), event.position, window, cx);
                            }),
                        )),
                ),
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
