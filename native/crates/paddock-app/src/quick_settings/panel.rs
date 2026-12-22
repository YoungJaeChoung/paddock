//! 빠른 설정 패널을 그린다: 창 전체를 덮는 투명 막(바깥을 누르면 닫힘)과 보기 줄 톱니 아래의 설정 판.
//! 줄 구성·선택지·놓일 자리는 `model`이 정하고, 이 파일은 그것을 그리고 누름을 창 동작으로 잇기만 한다.
use gpui_kit::{
    Context, Div, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, px,
};
use paddock_core::key_chord::KeyChord;
use paddock_core::key_encoding::ShortcutScheme;
use paddock_core::settings_text::{profile_of_shell, step_zoom_level};
use paddock_core::theme::{quick_settings as size, zoom_factor};
use serde_json::Value;

use super::model::{
    Choice, Field, INTERFACE_FONT_CANDIDATES, Row, TERMINAL_FONT_CANDIDATES, choices, current_value, font_options,
    outdated_daemon_hint, panel_rect,
};
use crate::chrome::{checkbox, zpx};
use crate::icons::{Icon, icon};
use crate::look::colors;
use crate::settings::{Settings, key};
use crate::shell_choice::{
    available_environments_with, default_shell_with, machine_default_distribution, profile_name_of,
};
use crate::terminal::paint::hsla;
use crate::window_view::WorkWindow;

/// 글꼴 선택상자에서 설정이 비어 있다는 뜻(창 틀 글꼴)의 선택지 이름.
const SYSTEM_FONT_LABEL: &str = "System default";

/// `field`를 고를 수 있는 선택지. 글꼴은 이 컴퓨터에 설치된 것(`installed`)만이고, 기본 셸은 열 수 있는 실행 환경이다.
fn field_choices(
    field: Field,
    settings: &Settings,
    installed: &[String],
) -> Vec<Choice> {
    let values = settings.values();
    let fonts = |candidates: &[&str]| {
        let current = current_value(field, values);
        font_options(installed, candidates, Some(current.as_str()))
    };
    match field {
        Field::TerminalFont => fonts(&TERMINAL_FONT_CANDIDATES)
            .into_iter()
            .map(|name| Choice { value: name.clone(), label: name })
            .collect(),
        Field::InterfaceFont => {
            let system = Choice { value: String::new(), label: SYSTEM_FONT_LABEL.to_string() };
            std::iter::once(system)
                .chain(
                    fonts(&INTERFACE_FONT_CANDIDATES)
                        .into_iter()
                        .map(|name| Choice { value: name.clone(), label: name }),
                )
                .collect()
        }
        Field::DefaultShell => available_environments_with(settings)
            .into_iter()
            .map(|environment| Choice {
                value: profile_of_shell(
                    environment.shell,
                    environment.wsl_distribution.as_deref(),
                    machine_default_distribution().map(String::as_str),
                ),
                label: environment.label,
            })
            .collect(),
        Field::Theme | Field::OnQuit | Field::RestoreOnRestart | Field::AgentPermissions | Field::WslClaudeLauncher => {
            choices(field)
        }
    }
}

/// 선택상자의 지금 값. 기본 셸은 설정이 없어도 실제로 쓰이는 셸이다.
fn field_current(
    field: Field,
    settings: &Settings,
) -> String {
    match field {
        Field::DefaultShell => {
            profile_name_of(&default_shell_with(settings), machine_default_distribution().map(String::as_str))
        }
        _ => current_value(field, settings.values()),
    }
}

/// 줄 이름과 그 아래 적용 대상 안내.
fn label_cell(row: Row) -> Div {
    let palette = colors();
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().text_size(zpx(size::LABEL_SIZE)).text_color(hsla(palette.fg)).child(row.label()))
        .child(div().text_size(zpx(size::HINT_SIZE)).text_color(hsla(palette.fg_muted)).child(row.applies_to()))
}

/// 줄 하나의 바깥 상자: 이름 칸과 오른쪽 조작 칸.
fn row_box() -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(size::ROW_GAP))
        .min_h(zpx(size::ROW_MIN_HEIGHT))
        .py(zpx(size::ROW_PADDING_Y))
}

/// 28x28 remove(−)·add(＋) 단추. 끝에 닿아 더 못 바꾸면 `disabled`로 흐리게 하고 눌러도 아무 일도 없다.
fn step_button(
    id: &'static str,
    picture: Icon,
    disabled: bool,
) -> gpui_kit::Stateful<Div> {
    let palette = colors();
    let button = div()
        .id(id)
        .flex_none()
        .w(zpx(size::STEP_SIZE))
        .h(zpx(size::STEP_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(zpx(size::STEP_RADIUS))
        .border_1()
        .border_color(hsla(palette.control_border))
        .bg(hsla(palette.control_bg))
        .child(icon(picture, size::ICON_SIZE, palette.fg));
    if disabled {
        button.opacity(0.4)
    } else {
        button.cursor_pointer().hover(|style| style.bg(hsla(colors().selected_bg)))
    }
}

/// ± 단추를 누를 때의 처리: 끝에 닿았으면(`enabled`가 거짓) 아무것도 바꾸지 않는다.
fn step_listener(
    row: Row,
    delta: i32,
    enabled: bool,
    cx: &mut Context<WorkWindow>,
) -> impl Fn(&MouseDownEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static {
    cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
        cx.stop_propagation();
        if enabled {
            this.quick_step(row, delta, window, cx);
        }
    })
}

/// − 값 + 줄(배율·글꼴 크기).
fn stepper_row(
    row: Row,
    value: String,
    can_decrease: bool,
    can_increase: bool,
    cx: &mut Context<WorkWindow>,
) -> Div {
    let palette = colors();
    let (less_id, more_id) = match row {
        Row::Zoom => ("quick-zoom-less", "quick-zoom-more"),
        Row::SidebarIndent => ("quick-indent-less", "quick-indent-more"),
        Row::MemoryNoticeMinimumMb => ("quick-memory-limit-less", "quick-memory-limit-more"),
        _ => ("quick-size-less", "quick-size-more"),
    };
    row_box()
        .child(label_cell(row))
        .child(
            step_button(less_id, Icon::Remove, !can_decrease)
                .on_mouse_down(MouseButton::Left, step_listener(row, -1, can_decrease, cx)),
        )
        .child(
            div()
                .min_w(zpx(size::VALUE_MIN_WIDTH))
                .flex()
                .justify_center()
                .text_size(zpx(size::VALUE_SIZE))
                .text_color(hsla(palette.fg_strong))
                .font_family(crate::look::terminal_family())
                .child(value),
        )
        .child(
            step_button(more_id, Icon::Add, !can_increase)
                .on_mouse_down(MouseButton::Left, step_listener(row, 1, can_increase, cx)),
        )
}

/// 선택상자 줄. 누르면 아래에 선택지가 펼쳐진다.
fn select_row(
    field: Field,
    row: Row,
    shown: String,
    is_expanded: bool,
    cx: &mut Context<WorkWindow>,
) -> Div {
    let palette = colors();
    let select = div()
        .id(("quick-select", field as usize))
        .flex_none()
        .w(zpx(size::SELECT_WIDTH))
        .h(zpx(size::SELECT_HEIGHT))
        .px(zpx(size::SELECT_PADDING_X))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(size::SELECT_CONTENT_GAP))
        .rounded(zpx(size::SELECT_RADIUS))
        .border_1()
        .border_color(hsla(if is_expanded { palette.accent } else { palette.control_border }))
        .bg(hsla(palette.control_bg))
        .text_size(zpx(size::LABEL_SIZE))
        .text_color(hsla(palette.fg_strong))
        .cursor_pointer()
        .hover(|style| style.bg(hsla(colors().hover_bg)))
        .child(div().flex_1().min_w_0().truncate().child(SharedString::from(shown)))
        .child(icon(Icon::ChevronDown, size::ICON_SIZE, if is_expanded { palette.accent } else { palette.fg_muted }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _event: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.quick_expand(field, cx);
            }),
        );
    row_box().child(label_cell(row)).child(select)
}

/// 펼친 선택지 목록. 지금 값에 체크 표시가 붙는다.
fn options_list(
    field: Field,
    options: Vec<Choice>,
    current: &str,
    cx: &mut Context<WorkWindow>,
) -> Div {
    let palette = colors();
    let mut list = div()
        .flex()
        .flex_col()
        .mb(zpx(size::OPTION_LIST_MARGIN_BOTTOM))
        .rounded(zpx(size::SELECT_RADIUS))
        .border_1()
        .border_color(hsla(palette.control_border))
        .bg(hsla(palette.control_bg));
    for (index, option) in options.into_iter().enumerate() {
        let chosen = option.value == current;
        let value = option.value.clone();
        list = list.child(
            div()
                .id(("quick-option", field as usize * 100 + index))
                .h(zpx(size::OPTION_HEIGHT))
                .px(zpx(size::SELECT_PADDING_X * 2.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(size::OPTION_GAP))
                .text_size(zpx(size::LABEL_SIZE))
                .text_color(hsla(if chosen { palette.accent } else { palette.fg_strong }))
                .cursor_pointer()
                .hover(|style| style.bg(hsla(colors().selected_bg)))
                .child(
                    div()
                        .flex_none()
                        .w(zpx(size::OPTION_CHECK_WIDTH))
                        .children(chosen.then(|| icon(Icon::Check, size::ICON_SIZE, palette.accent))),
                )
                .child(div().flex_1().min_w_0().truncate().child(SharedString::from(option.label)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.quick_choose(field, value.clone(), window, cx);
                    }),
                ),
        );
    }
    list
}

/// 켬/끔 줄(에이전트 완료 소리, 터미널 선택 자동 복사, 상태 줄 항목 넷).
fn toggle_row(
    row: Row,
    on: bool,
    cx: &mut Context<WorkWindow>,
) -> Div {
    let id = match row {
        Row::CopyOnSelection => "quick-copy-on-selection",
        Row::ClaudeUsage => "quick-status-claude",
        Row::CodexUsage => "quick-status-codex",
        Row::AgyUsage => "quick-status-agy",
        Row::Memory => "quick-status-memory",
        Row::MemoryNotice => "quick-memory-notice",
        Row::AgentStatus => "quick-agent-status",
        _ => "quick-sound",
    };
    row_box().child(label_cell(row)).child(
        div()
            .id(id)
            .flex_none()
            .p(zpx(size::SOUND_HIT_PADDING))
            .rounded(zpx(size::STEP_RADIUS))
            .cursor_pointer()
            .hover(|style| style.bg(hsla(colors().hover_bg)))
            .child(checkbox(on))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    match row {
                        Row::CopyOnSelection => this.quick_toggle_copy_on_selection(window, cx),
                        Row::ClaudeUsage | Row::CodexUsage | Row::AgyUsage | Row::Memory => {
                            this.quick_toggle_status_item(row, window, cx)
                        }
                        Row::MemoryNotice => this.quick_toggle_memory_notice(window, cx),
                        Row::AgentStatus => this.quick_toggle_agent_status(window, cx),
                        _ => this.quick_toggle_sound(window, cx),
                    }
                }),
            ),
    )
}

/// 단축키 줄. 지금 키를 보이는 단추를 누르면 다음 키 누름을 새 단축키로 받고, 기본값이 아니면 `Reset` 단추가 붙는다.
fn shortcut_row(
    row: Row,
    window_view: &WorkWindow,
    cx: &mut Context<WorkWindow>,
) -> Div {
    let palette = colors();
    let recording = window_view.quick.recording;
    let chord = &window_view.waiting_flow.chord;
    // 받을 수 없는 키를 눌렀으면 안내 자리에 이유를 보인다.
    let message = recording.and_then(|recording| recording.message);
    let shown = match recording {
        Some(_) => "Press a key\u{2026}".to_string(),
        None => chord.label(ShortcutScheme::NATIVE),
    };
    let button = |id: &'static str, label: String, is_active: bool| {
        div()
            .id(id)
            .flex_none()
            .h(zpx(size::SELECT_HEIGHT))
            .px(zpx(size::SELECT_PADDING_X))
            .flex()
            .items_center()
            .rounded(zpx(size::SELECT_RADIUS))
            .border_1()
            .border_color(hsla(if is_active { palette.accent } else { palette.control_border }))
            .bg(hsla(palette.control_bg))
            .text_size(zpx(size::LABEL_SIZE))
            .text_color(hsla(palette.fg_strong))
            .cursor_pointer()
            .hover(|style| style.bg(hsla(colors().hover_bg)))
            .child(SharedString::from(label))
    };
    let reset = (*chord != KeyChord::default()).then(|| {
        button("quick-shortcut-reset", "Reset".to_string(), false).on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _event: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                let value = Value::String(KeyChord::default().to_setting());
                this.apply_setting(key::NEXT_WAITING_SHORTCUT, value, cx);
            }),
        )
    });
    let hint = div()
        .text_size(zpx(size::HINT_SIZE))
        .text_color(hsla(if message.is_some() { palette.warning } else { palette.fg_muted }))
        .child(message.unwrap_or_else(|| row.applies_to()));
    row_box()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().text_size(zpx(size::LABEL_SIZE)).text_color(hsla(palette.fg)).child(row.label()))
                .child(hint),
        )
        .children(reset)
        .child(button("quick-shortcut", shown, recording.is_some()).on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.start_shortcut_recording(window, cx);
            }),
        ))
}

/// 마지막 줄: 설정과 무관하게 이번만 모든 터미널을 끝내고 앱을 닫는다.
fn quit_row(cx: &mut Context<WorkWindow>) -> impl IntoElement {
    let palette = colors();
    div()
        .mt(zpx(size::LAST_ROW_MARGIN_TOP))
        .pt(zpx(size::LAST_ROW_PADDING_TOP))
        .border_t_1()
        .border_color(hsla(palette.border_subtle))
        .child(
            div()
                .id("quick-quit-stop")
                .px(zpx(size::LAST_ROW_PADDING_X))
                .pt(zpx(size::LAST_ROW_BUTTON_PADDING_TOP))
                .pb(zpx(size::LAST_ROW_PADDING_BOTTOM))
                .rounded(zpx(size::LAST_ROW_RADIUS))
                .flex()
                .flex_col()
                .cursor_pointer()
                .hover(|style| style.bg(hsla(colors().selected_bg)))
                .child(
                    div()
                        .text_size(zpx(size::LABEL_SIZE))
                        .text_color(hsla(palette.danger))
                        .child(Row::QuitAndStopAll.label()),
                )
                .child(
                    div()
                        .text_size(zpx(size::HINT_SIZE))
                        .text_color(hsla(palette.fg_muted))
                        .child(Row::QuitAndStopAll.applies_to()),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.quit_and_stop_all(window, cx);
                    }),
                ),
        )
}

/// 열린 빠른 설정 패널을 그린다.
pub fn quick_panel(
    window_view: &WorkWindow,
    viewport: (f32, f32),
    cx: &mut Context<WorkWindow>,
) -> impl IntoElement {
    let palette = colors();
    // 패널을 열 때(그리고 값을 바꿀 때) 읽어 둔 설정이다. 그릴 때마다 파일을 다시 읽지 않는다.
    let settings = window_view.quick_settings();
    let values = settings.values();
    let appearance = values.appearance();
    let zoom_level = appearance.zoom_level;
    let rect = panel_rect(viewport, crate::look::zoom(), window_view.sidebar_width);
    let expanded = window_view.quick.expanded;
    let installed = window_view.installed_fonts();

    let mut panel = div()
        .id("quick-settings")
        .absolute()
        .left(px(rect.left))
        .top(px(rect.top))
        .w(px(rect.width))
        .max_h(px(rect.max_height))
        .overflow_y_scroll()
        .p(zpx(size::PADDING))
        .flex()
        .flex_col()
        .rounded(zpx(size::RADIUS))
        .border_1()
        .border_color(hsla(palette.popup_border))
        .bg(hsla(palette.popup_bg))
        .text_color(hsla(palette.fg))
        .text_size(zpx(size::FONT_SIZE))
        .shadow_lg()
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_this, _event: &MouseDownEvent, _window, cx| cx.stop_propagation()),
        )
        .child(
            div()
                .mb(zpx(size::TITLE_MARGIN_BOTTOM))
                .text_size(zpx(size::FONT_SIZE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hsla(palette.fg_strong))
                .child("Quick settings"),
        );
    for row in Row::ALL {
        let select_field = match row {
            Row::Theme => Some(Field::Theme),
            Row::TerminalFont => Some(Field::TerminalFont),
            Row::InterfaceFont => Some(Field::InterfaceFont),
            Row::DefaultShell => Some(Field::DefaultShell),
            Row::OnQuit => Some(Field::OnQuit),
            Row::RestoreOnRestart => Some(Field::RestoreOnRestart),
            Row::AgentPermissions => Some(Field::AgentPermissions),
            Row::WslClaudeLauncher => Some(Field::WslClaudeLauncher),
            Row::Zoom
            | Row::FontSize
            | Row::SidebarIndent
            | Row::CopyOnSelection
            | Row::NextWaiting
            | Row::DoneSound
            | Row::ClaudeUsage
            | Row::CodexUsage
            | Row::AgyUsage
            | Row::Memory
            | Row::MemoryNotice
            | Row::MemoryNoticeMinimumMb
            | Row::AgentStatus
            | Row::QuitAndStopAll => None,
        };
        if let Some(field) = select_field {
            let options = field_choices(field, settings, installed);
            let current = field_current(field, settings);
            let shown = options
                .iter()
                .find(|option| option.value == current)
                .map(|option| option.label.clone())
                .unwrap_or_else(|| if current.is_empty() { SYSTEM_FONT_LABEL.to_string() } else { current.clone() });
            panel = panel.child(select_row(field, row, shown, expanded == Some(field), cx));
            if expanded == Some(field) {
                panel = panel.child(options_list(field, options, &current, cx));
            }
        } else {
            panel = match row {
                Row::Zoom => panel.child(stepper_row(
                    row,
                    format!("{}%", (zoom_factor(zoom_level) * 100.0).round()),
                    step_zoom_level(zoom_level, -1) != zoom_level.round(),
                    step_zoom_level(zoom_level, 1) != zoom_level.round(),
                    cx,
                )),
                Row::FontSize => panel.child(stepper_row(
                    row,
                    format!("{}px", appearance.terminal_font_size),
                    appearance.terminal_font_size > paddock_core::settings_text::limit::FONT_SIZE_MIN,
                    appearance.terminal_font_size < paddock_core::settings_text::limit::FONT_SIZE_MAX,
                    cx,
                )),
                Row::SidebarIndent => panel.child(stepper_row(
                    row,
                    format!("{}px", appearance.sidebar_indent),
                    appearance.sidebar_indent > paddock_core::settings_text::limit::SIDEBAR_INDENT_MIN,
                    appearance.sidebar_indent < paddock_core::settings_text::limit::SIDEBAR_INDENT_MAX,
                    cx,
                )),
                Row::MemoryNotice => panel.child(toggle_row(row, values.memory_notice(), cx)),
                Row::AgentStatus => panel.child(toggle_row(row, values.agent_status_hook(), cx)),
                Row::MemoryNoticeMinimumMb => {
                    let minimum = values.memory_notice_minimum_mb();
                    panel.child(stepper_row(
                        row,
                        format!("{minimum} MB"),
                        minimum > 0,
                        minimum < paddock_core::settings_text::limit::MEMORY_NOTICE_MB_MAX,
                        cx,
                    ))
                }
                Row::CopyOnSelection => panel.child(toggle_row(row, appearance.copy_on_selection, cx)),
                Row::NextWaiting => panel.child(shortcut_row(row, window_view, cx)),
                Row::DoneSound => panel.child(toggle_row(row, values.agent_done_sound(), cx)),
                Row::ClaudeUsage | Row::CodexUsage | Row::AgyUsage | Row::Memory => {
                    let item_key = row.status_item_key().unwrap_or_default();
                    panel.child(toggle_row(row, values.status_item(item_key), cx))
                }
                _ => panel.child(quit_row(cx)),
            };
        }
    }
    if let Some(hint) = outdated_daemon_hint(window_view.daemon_outdated) {
        panel = panel.child(
            div()
                .id("quick-outdated-daemon")
                .px(zpx(size::LAST_ROW_PADDING_X))
                .text_size(zpx(size::HINT_SIZE))
                .text_color(hsla(palette.fg_muted))
                .child(hint),
        );
    }
    div()
        .id("quick-settings-scrim")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _event: &MouseDownEvent, window, cx| this.close_quick_settings(window, cx)),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, _event: &MouseDownEvent, window, cx| this.close_quick_settings(window, cx)),
        )
        .child(panel)
}
