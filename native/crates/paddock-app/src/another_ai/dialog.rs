//! Use another AI 창 그리기: 일 고르기, 인용과 함께 넘길 것, 글 칸, 보낼 곳 한 줄 선택, 아래 줄.
//!
//! 무엇이 보이고 눌리는지는 `dialog_model`이 정하고, 이 파일은 그것을 그려 누름을 `actions`로 잇기만 한다.
use gpui_kit::component::input::{Paste, Textarea, TextareaState};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::{
    Context, Deferred, Div, Entity, FontWeight, InteractiveElement, MouseButton, MouseDownEvent, ParentElement,
    ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window, deferred, div,
};
use paddock_core::menu_nav::MenuNav;
use paddock_core::theme::{accounts_dialog, dialog as dialog_size, files_header, quick_settings as select, text};

use super::dialog_model::{DialogModel, Quote, Readiness, RowView, Share, Task, label, list_max_height};
use crate::chrome::{ButtonKind, button, checkbox, dialog_sized, zpx};
use crate::icons::{Icon, icon};
use crate::look::{colors, zoom};
use crate::terminal::paint::hsla;
use crate::window_view::{StartAnotherAi, WorkWindow};

/// 창의 크기(100% 배율의 px).
mod size {
    pub const WIDTH: f32 = 700.0;
    /// 스크롤하는 본문 아래의 보낼 곳 줄과 단추 줄이 차지하는 높이.
    pub const FOOTER_HEIGHT: f32 = 130.0;
    pub const BODY_MIN_HEIGHT: f32 = 120.0;
    /// 묶음 사이의 간격.
    pub const GROUP_GAP: f32 = 18.0;
    /// 묶음 안의 간격.
    pub const INNER_GAP: f32 = 6.0;
    /// 제목과 그 아래 입력칸·선택 상자 사이의 간격.
    pub const TITLE_GAP: f32 = 4.0;
    /// 인용 묶음의 세로선 너비와 글 사이.
    pub const QUOTE_BAR: f32 = 2.0;
    pub const QUOTE_INDENT: f32 = 12.0;
    /// 일 고르기 카드.
    pub const CARD_GAP: f32 = 10.0;
    pub const CARD_PADDING_X: f32 = 14.0;
    pub const CARD_PADDING_Y: f32 = 10.0;
    pub const CARD_RADIUS: f32 = 6.0;
    /// 보낼 곳 한 줄과 열린 목록의 행.
    pub const CHOICE_HEIGHT: f32 = 32.0;
    pub const CHOICE_GAP: f32 = 8.0;
    pub const AVATAR: f32 = 18.0;
    pub const TICK_WIDTH: f32 = 14.0;
    /// 열린 목록의 최대 높이(행 여덟 개쯤): 넘치면 마지막 행이 잘려 보여 더 있음을 알리고 목록 안에서 스크롤한다. 창이 낮으면 창 높이의 절반을 넘지 않는다.
    pub const LIST_MAX_HEIGHT: f32 = 264.0;
    /// 넘치는 목록의 세로 스크롤바가 차지하는 오른쪽 자리. 행의 체크 표시가 스크롤바 밑에 깔리지 않게 비워 둔다.
    pub const LIST_SCROLLBAR_GUTTER: f32 = 12.0;
    pub const LIST_PADDING: f32 = 4.0;
    pub const LIST_RADIUS: f32 = 6.0;
    pub const LIST_GAP: f32 = 4.0;
    pub const BADGE_PADDING_X: f32 = 6.0;
    pub const BADGE_RADIUS: f32 = 3.0;
    pub const INPUT_PADDING: f32 = 6.0;
    pub const SHARE_GAP: f32 = 14.0;
}

/// 도구를 구별하는 원의 바탕색.
mod avatar_color {
    pub const CLAUDE: u32 = 0xc15f3c;
    pub const CODEX: u32 = 0x0f7b5f;
    pub const ANTIGRAVITY: u32 = 0x3367d6;
    pub const LETTER: u32 = 0xffffff;
    /// `Current` 표시의 바탕.
    pub const BADGE: u32 = 0x4d4d4d;
}

/// 열린 창.
pub struct UseAnotherAiState {
    /// 창을 열 때 보던 터미널. 의견의 답을 이 터미널로 돌려받는다.
    pub terminal: u32,
    pub model: DialogModel,
    /// 의견 글 칸(`Question for the other AI`), 일 넘기기 글 칸, 자동 감수 기준 칸.
    pub opinion_input: Entity<TextareaState>,
    pub handover_input: Entity<TextareaState>,
    pub auto_check_input: Entity<TextareaState>,
    /// 보낼 곳 목록. 열려 있으면 키보드 강조를 쥔다.
    pub list: Option<MenuNav>,
    /// 열린 목록의 스크롤 위치. 열 때마다 새로 만들어, 열 때 고른 행과 키보드로 옮긴 강조 행이 보이게 스크롤한다.
    pub list_scroll: ScrollHandle,
    /// 새 터미널을 여는 중이다. 열리면 창이 닫히고, 실패하면 글이 남은 채 창이 그대로라 다시 보낼 수 있다.
    pub is_sending: bool,
}

impl UseAnotherAiState {
    /// 이 창의 번호. 붙여 넣은 그림의 저장 결과가 돌아올 때 같은 창인지 가리는 데 쓰고, 창을 열 때마다 다르다(의견 글 칸의 번호).
    pub fn window_id(&self) -> u64 {
        self.opinion_input.entity_id().as_u64()
    }

    /// 일의 글 칸.
    pub fn input_of(
        &self,
        task: Task,
    ) -> &Entity<TextareaState> {
        match task {
            Task::Opinion => &self.opinion_input,
            Task::Handover => &self.handover_input,
            Task::AutoCheck => &self.auto_check_input,
        }
    }
}

/// 도구의 첫 글자를 담은 색 원.
pub(crate) fn provider_avatar(
    provider: &str,
    diameter: f32,
) -> Div {
    let (letter, color) = match provider {
        "claude" => ("C", avatar_color::CLAUDE),
        "codex" => ("X", avatar_color::CODEX),
        _ => ("A", avatar_color::ANTIGRAVITY),
    };
    div()
        .flex_none()
        .w(zpx(diameter))
        .h(zpx(diameter))
        .flex()
        .items_center()
        .justify_center()
        .rounded(zpx(diameter / 2.0))
        .bg(hsla(color))
        .text_color(hsla(avatar_color::LETTER))
        .text_size(zpx(text::TINY))
        .font_weight(FontWeight::SEMIBOLD)
        .child(letter)
}

/// 열린 창을 그린다. 상태가 없으면 None이다.
pub fn use_another_ai_dialog(
    window_view: &WorkWindow,
    window: &Window,
    cx: &mut Context<WorkWindow>,
) -> Option<Div> {
    let state = window_view.another_ai.as_ref()?;
    let rows = window_view.another_ai_rows();
    let is_busy = window_view.another_ai_origin_is_busy();
    let model = &state.model;
    // 새 터미널을 여는 동안은 시작 단추가 흐려져 되누를 수 없다.
    let readiness =
        if state.is_sending { Readiness::Blocked(label::OPENING.to_string()) } else { model.readiness(&rows, is_busy) };
    let is_continue = model.is_continue(&rows);
    // 열린 목록의 높이는 고정이고(낮은 창에서는 창 높이의 절반까지), 넘치면 목록 안에서 스크롤한다.
    let list_height = list_max_height(f32::from(window.viewport_size().height) / zoom(), size::LIST_MAX_HEIGHT);
    // 제목줄과 아래 두 줄은 늘 보이고, 그 사이 본문만 창 높이에 맞춰 줄어들며 스크롤한다.
    let max_height = (f32::from(window.viewport_size().height) / zoom()
        - accounts_dialog::SCREEN_MARGIN
        - dialog_size::TITLE_HEIGHT
        - 2.0 * dialog_size::CONTENT_PADDING
        - size::FOOTER_HEIGHT)
        .max(size::BODY_MIN_HEIGHT);
    let body = div()
        .id("another-ai-body")
        .max_h(zpx(max_height))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(zpx(size::GROUP_GAP))
        .child(task_cards(model, cx))
        .children(quote_group(model, is_continue, cx))
        .child(text_section(state, model.task(), is_continue));
    let content = div()
        .flex()
        .flex_col()
        .gap(zpx(size::GROUP_GAP))
        .child(body)
        .child(send_to(state, &rows, list_height, cx))
        .child(footer(model, &rows, &readiness, cx));
    // 창 뿌리의 키 문맥은 글 칸 안의 Ctrl+Enter를 시작 동작으로 잇는 데 쓴다(글 칸의 기본 동작은 줄바꿈이다).
    let dialog = dialog_sized(&window_view.overlay_focus, "Use another AI", size::WIDTH, content)
        .key_context("AnotherAiDialog")
        .on_action(cx.listener(|this, _: &StartAnotherAi, window, cx| this.commit_another_ai(window, cx)))
        // 글 칸의 Ctrl+V와 오른쪽 메뉴의 `Paste`가 함께 지나는 자리: 글자는 입력칸에 맡기고, 그림·파일은 여기서 받는다.
        .capture_action(cx.listener(|this, _: &Paste, window, cx| this.another_ai_paste(window, cx)));
    // 창의 빈 곳(제목·인용·여백·글 칸 둘레)을 눌러도 초점이 창 뿌리로 가지 않고 글 칸에 남는다. 안쪽 누름 처리가 모두 끝난 뒤
    // 이 처리가 마지막으로 돌며, 모든 마우스 단추를 받아 오른쪽 메뉴를 연 글 칸의 초점도 잃지 않는다.
    let dialog =
        [MouseButton::Left, MouseButton::Right, MouseButton::Middle].into_iter().fold(dialog, |dialog, button| {
            dialog.on_mouse_down(
                button,
                cx.listener(|this, _event: &MouseDownEvent, window, cx| this.another_ai_after_press(window, cx)),
            )
        });
    Some(dialog)
}

fn muted_small(text_value: impl Into<SharedString>) -> Div {
    div().text_size(zpx(text::SMALL)).text_color(hsla(colors().fg_muted)).child(text_value.into())
}

/// 맨 위의 세 카드: 일을 고른다.
fn task_cards(
    model: &DialogModel,
    cx: &mut Context<WorkWindow>,
) -> Div {
    let origin_tool = model.origin_tool();
    div().flex_none().flex().flex_row().gap(zpx(size::CARD_GAP)).children(
        [Task::Opinion, Task::Handover, Task::AutoCheck].map(|task| {
            let palette = colors();
            let is_chosen = model.task() == task;
            div()
                .id(match task {
                    Task::Opinion => "another-ai-task-opinion",
                    Task::Handover => "another-ai-task-handover",
                    Task::AutoCheck => "another-ai-task-auto-check",
                })
            .flex_1()
            .min_w_0()
            .px(zpx(size::CARD_PADDING_X))
            .py(zpx(size::CARD_PADDING_Y))
            .rounded(zpx(size::CARD_RADIUS))
            .border_1()
            .border_color(hsla(if is_chosen { palette.accent } else { palette.control_border }))
            .bg(hsla(if is_chosen { palette.selected_bg } else { palette.control_bg }))
            .cursor_pointer()
            .hover(|style| style.bg(hsla(colors().selected_bg)))
            .child(
                div()
                    .text_size(zpx(text::UI))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(palette.fg_strong))
                    .child(task.title()),
            )
            .child(muted_small(task.about(origin_tool.as_deref())))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                    // 창의 판이 초점을 가져가면 글 칸의 키 입력이 끊긴다.
                    window.prevent_default();
                    this.another_ai_choose_task(task, window, cx)
                }),
            )
    }))
}

/// 인용 묶음: 왼쪽 세로선 안에 마지막 답(또는 고른 글)의 앞 두 줄과 `Also shared:` 체크가 같은 시작선으로 놓인다.
/// 보일 것이 없으면 None이다.
fn quote_group(
    model: &DialogModel,
    is_continue: bool,
    cx: &mut Context<WorkWindow>,
) -> Option<Div> {
    let palette = colors();
    let group = div()
        .flex_none()
        .flex()
        .flex_col()
        .gap(zpx(size::INNER_GAP))
        .pl(zpx(size::QUOTE_INDENT))
        .border_l(zpx(size::QUOTE_BAR))
        .border_color(hsla(palette.control_border));
    let quote = match model.quote() {
        Quote::Reading => Some(muted_small(label::READING_ANSWER)),
        Quote::Shown { title, lines, from } => Some(
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .justify_between()
                        .gap(zpx(size::GROUP_GAP))
                        .text_size(zpx(text::SMALL))
                        .child(div().min_w_0().truncate().text_color(hsla(palette.fg_strong)).child(title))
                        .child(div().flex_none().text_color(hsla(palette.fg_muted)).child(format!("From {from}"))),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .text_size(zpx(text::SMALL))
                        .text_color(hsla(palette.fg_muted))
                        .children(lines.into_iter().map(|line| div().truncate().child(line))),
                ),
        ),
        Quote::Empty => None,
    };
    let shares = (!is_continue).then(|| share_row(model, cx)).flatten();
    let is_shown = quote.is_some() || shares.is_some();
    is_shown.then(|| group.children(quote).children(shares))
}

/// `Also shared:` 줄. 폴더를 읽는 중이면 그 사실을 보이고, 넘길 자료가 하나도 없으면 줄이 없다.
fn share_row(
    model: &DialogModel,
    cx: &mut Context<WorkWindow>,
) -> Option<Div> {
    let palette = colors();
    let views = model.shares();
    let is_reading = model.is_reading_git();
    (is_reading || !views.is_empty()).then(|| {
        div()
            .flex_none()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(zpx(size::SHARE_GAP))
            .text_size(zpx(text::UI))
            .child(muted_small("Also shared:"))
            .children(views.into_iter().map(|view| {
                let share = view.share;
                div()
                    .id(match share {
                        Share::Messages => "another-ai-share-messages",
                        Share::GitDiff => "another-ai-share-diff",
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(select::OPTION_GAP))
                    .cursor_pointer()
                    .child(checkbox(view.checked))
                    .child(view.label)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                            window.prevent_default();
                            this.another_ai_toggle_share(share, cx)
                        }),
                    )
            }))
            .children(is_reading.then(|| div().text_color(hsla(palette.fg_muted)).child(label::READING_FOLDER)))
    })
}

/// 글 칸: 일마다 이름과 입력칸이 다르다. 같은 대화를 이어 열 때는 글 칸 대신 안내 한 줄이다.
fn text_section(
    state: &UseAnotherAiState,
    task: Task,
    is_continue: bool,
) -> Div {
    let palette = colors();
    let section = div().flex_none().flex().flex_col().gap(zpx(size::TITLE_GAP));
    if is_continue {
        section.child(div().text_size(zpx(text::UI)).text_color(hsla(palette.fg_muted)).child(label::CONTINUES))
    } else {
        section.child(section_title(task.text_label())).child(
            div()
                .p(zpx(size::INPUT_PADDING))
                .rounded(zpx(select::SELECT_RADIUS))
                .border_1()
                .border_color(hsla(palette.control_border))
                .bg(hsla(palette.control_bg))
                .text_size(zpx(text::DIALOG_BODY))
                .child(
                    Textarea::new(state.input_of(task))
                        .appearance(false)
                        .bordered(false)
                        .text_size(zpx(text::DIALOG_BODY)),
                ),
        )
    }
}

fn section_title(title: impl Into<SharedString>) -> Div {
    div()
        .text_size(zpx(text::SMALL))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(colors().fg_muted))
        .child(title.into())
}

/// 보낼 곳 행의 내용(한 줄): 도구 색 원, 이름(지금 계정이면 `Current`), 오른쪽 끝의 작은 글(줄임).
/// 이름이 먼저 자리를 갖고 작은 글이 먼저 줄어든다.
fn choice_content(row: &RowView) -> Div {
    let palette = colors();
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(size::CHOICE_GAP))
        .child(provider_avatar(&row.provider, size::AVATAR))
        .child(div().min_w_0().truncate().child(row.name.clone()))
        .children(row.is_current.then(|| {
            div()
                .flex_none()
                .px(zpx(size::BADGE_PADDING_X))
                .rounded(zpx(size::BADGE_RADIUS))
                .bg(hsla(avatar_color::BADGE))
                .text_size(zpx(text::TINY))
                .text_color(hsla(avatar_color::LETTER))
                .child(label::CURRENT)
        }))
        // 남는 자리를 모두 쥐므로 이름이 길어지면 이 글이 먼저 줄어든다.
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_right()
                .text_size(zpx(text::SMALL))
                .text_color(hsla(palette.fg_muted))
                .child(row.hint.clone()),
        )
}

/// `Send to` 줄: 고른 곳 한 줄이 보이고, 누르면 목록이 줄 위로 열린다. 목록 밖을 누르면 닫힌다.
fn send_to(
    state: &UseAnotherAiState,
    rows: &[RowView],
    list_height: f32,
    cx: &mut Context<WorkWindow>,
) -> Div {
    let palette = colors();
    let chosen = rows.iter().find(|row| row.is_chosen);
    let is_open = state.list.is_some();
    let frame = div()
        .id("another-ai-target")
        .h(zpx(size::CHOICE_HEIGHT))
        .px(zpx(select::SELECT_PADDING_X))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(size::CHOICE_GAP))
        .rounded(zpx(select::SELECT_RADIUS))
        .border_1()
        .border_color(hsla(if is_open { palette.accent } else { palette.control_border }))
        .bg(hsla(palette.control_bg))
        .text_size(zpx(text::UI))
        .cursor_pointer()
        .hover(|style| style.bg(hsla(colors().hover_bg)));
    let frame = match chosen {
        Some(row) => frame.child(choice_content(row)),
        None => frame.child(div().flex_1().text_color(hsla(palette.fg_muted)).child(if rows.is_empty() {
            label::READING_ACCOUNTS
        } else {
            label::NO_TARGET
        })),
    }
    .child(icon(Icon::ChevronDown, select::ICON_SIZE, if is_open { palette.accent } else { palette.fg_muted }))
    .on_mouse_down(
        MouseButton::Left,
        // 목록이 열려 있었으면 이 줄은 목록 밖이라 목록의 바깥 누름이 이미 닫았다. 여기서 다시 열면 줄을 눌러도 닫히지 않는다.
        cx.listener(move |this, _event: &MouseDownEvent, _window, cx| {
            if !is_open {
                this.another_ai_open_list(cx)
            }
        }),
    );
    let mut wrapper = div().relative().flex_none().flex().flex_col().gap(zpx(size::TITLE_GAP));
    wrapper = wrapper.child(section_title("Send to")).child(frame);
    if let Some(nav) = state.list {
        wrapper = wrapper.child(target_list(rows, nav, &state.list_scroll, list_height, cx));
    }
    wrapper
}

/// 열린 보낼 곳 목록: 줄 위로 열리고 고른 행에 체크가 붙는다. 고를 수 없는 행은 흐리고 눌리지 않는다.
///
/// 목록은 뒤에 겹친 것(체크·일 카드·스크롤하는 본문)이 누름과 휠을 받지 않게 막고, 목록 밖을 누를 때만 닫힌다.
/// 행이 `max_height`를 넘으면 목록 안에서 스크롤하고 세로 스크롤바가 늘 보인다.
fn target_list(
    rows: &[RowView],
    nav: MenuNav,
    scroll: &ScrollHandle,
    max_height: f32,
    cx: &mut Context<WorkWindow>,
) -> Deferred {
    let palette = colors();
    let has_scrollbar = f32::from(scroll.max_offset().y) > 0.0;
    let mut list = div()
        .id("another-ai-target-scroll")
        .max_h(zpx(max_height))
        .overflow_y_scroll()
        .track_scroll(scroll)
        .pr(zpx(if has_scrollbar { size::LIST_SCROLLBAR_GUTTER } else { 0.0 }));
    for (index, row) in rows.iter().enumerate() {
        let key = row.key.clone();
        let is_highlighted = nav.highlight == Some(index);
        let item = div()
            .id(("another-ai-target-option", index))
            .min_h(zpx(size::CHOICE_HEIGHT))
            .px(zpx(select::SELECT_PADDING_X))
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(size::CHOICE_GAP))
            .rounded(zpx(select::SELECT_RADIUS))
            .text_size(zpx(text::UI))
            .text_color(hsla(palette.fg_strong))
            .bg(hsla(if is_highlighted && row.can_pick { palette.selected_bg } else { palette.popup_bg }))
            .child(choice_content(row))
            .child(
                div()
                    .flex_none()
                    .w(zpx(size::TICK_WIDTH))
                    .children(row.is_chosen.then(|| icon(Icon::Check, select::ICON_SIZE, palette.fg_strong))),
            );
        list = list.child(if row.can_pick {
            item.cursor_pointer()
                .on_mouse_move(cx.listener(move |this, _event: &gpui_kit::MouseMoveEvent, _window, cx| {
                    this.another_ai_hover(index, cx)
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                        window.prevent_default();
                        this.another_ai_choose_target(&key, window, cx)
                    }),
                )
        } else {
            item.opacity(files_header::DISABLED_OPACITY)
        });
    }
    // 스크롤바는 스크롤하는 영역과 같은 크기의 겹침 층에 그린다(스크롤하는 영역 안에 두면 내용과 함께 움직인다).
    let thumb = hsla(palette.fg_muted);
    let thumb_hover = hsla(palette.fg_strong);
    let scrollbar = div().absolute().inset_0().child(
        Scrollbar::vertical(scroll)
            .id("another-ai-target-scrollbar")
            .mode(ScrollbarMode::Always)
            .viewport_from_layout()
            .styles(move |styles| {
                styles.thumb(move |style| style.bg(thumb)).thumb_hover(move |style| style.bg(thumb_hover))
            }),
    );
    // 창 판의 테두리(자식 뒤에 그려진다)와 다른 요소 위에 놓도록 가장 나중에 그린다. 자리는 원래 자리에서 잡고(절대 배치), 그릴 때만 미룬다.
    deferred(
        div()
            .id("another-ai-target-list")
            .absolute()
            .left_0()
            .right_0()
            .bottom_full()
            .mb(zpx(size::LIST_GAP))
            .p(zpx(size::LIST_PADDING))
            .rounded(zpx(size::LIST_RADIUS))
            .border_1()
            .border_color(hsla(palette.popup_border))
            .bg(hsla(palette.popup_bg))
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(
                cx.listener(|this, _event: &MouseDownEvent, window, cx| this.another_ai_close_list(window, cx)),
            )
            .child(div().relative().child(list).child(scrollbar)),
    )
    .with_priority(1)
}

/// 아래 줄: 아직 보내지 못하는 이유, `Cancel`, 시작 단추(`Send to …`·`Continue with …`).
fn footer(
    model: &DialogModel,
    rows: &[RowView],
    readiness: &Readiness,
    cx: &mut Context<WorkWindow>,
) -> Div {
    let palette = colors();
    let (message, color) = match readiness {
        // 보내기를 막는 이유가 없을 때만 붙여넣기 안내(그림 저장 실패·경로 거부)를 보인다. 보내기는 막지 않는다.
        Readiness::Ready => match model.paste_notice() {
            Some(notice) => (notice.to_string(), palette.warning),
            None => (String::new(), palette.fg_muted),
        },
        Readiness::Blocked(reason) => {
            let is_waiting = [
                label::READING_ACCOUNTS,
                label::READING_ANSWER,
                label::READING_FOLDER,
                label::OPENING,
                label::SAVING_IMAGE,
            ]
            .contains(&reason.as_str());
            (reason.clone(), if is_waiting { palette.fg_muted } else { palette.warning })
        }
    };
    let cancel = button("Cancel", ButtonKind::Secondary).on_mouse_down(
        MouseButton::Left,
        cx.listener(|this, _event: &MouseDownEvent, window, cx| this.cancel_overlay(window, cx)),
    );
    let start = button(model.start_label(rows), ButtonKind::Primary);
    let start = if *readiness == Readiness::Ready {
        start.on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _event: &MouseDownEvent, window, cx| this.commit_another_ai(window, cx)),
        )
    } else {
        start.opacity(files_header::DISABLED_OPACITY).cursor_default()
    };
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(dialog_size::BUTTON_GAP))
        .child(div().flex_1().min_w_0().text_size(zpx(text::SMALL)).text_color(hsla(color)).child(message))
        .child(cancel.flex_none())
        // 계정 이름이 길면 단추가 줄어들어 창 밖으로 넘치지 않는다.
        .child(start.flex_shrink(1.0).min_w_0().truncate())
}
