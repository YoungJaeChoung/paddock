//! 기다리는 터미널로 가기와 자동 복귀의 창 동작: 주기 확인, 여는 동작(단축키·단추), 돌아가기, 단추 그리기.
//!
//! 누가 기다리고 언제 돌아가는지는 `paddock_core::waiting`이, 화면 없는 판단은 `waiting_model`이 정한다.
//! 여기는 `WorkWindow`의 터미널·창을 그 값으로 옮긴다.
use std::collections::BTreeMap;

use gpui_kit::{
    Context, Div, InteractiveElement, Keystroke, MouseButton, MouseDownEvent, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, Window, div,
};
use paddock_core::key_chord::KeyChord;
use paddock_core::key_encoding::{KeyInput, ShortcutScheme};
use paddock_core::theme::{tab, waiting_button};
use paddock_core::waiting::{InputKind, Step, Visit, Waiting};
use serde_json::Value;

use crate::chrome::zpx;
use crate::look::{colors, scaled};
use crate::overlay::Overlay;
use crate::settings::key;
use crate::terminal::paint::hsla;
use crate::waiting_model::{
    ActiveWindow, FileSpot, Recorded, Recording, Spot, Whereabouts, button_text, closed_terminals, recorded,
};
use crate::window_view::WorkWindow;
use crate::work::list_view::terminal_state;
use crate::workspace::TabRef;

/// 창이 들고 있는 기다림 기록·들르기·단축키.
#[derive(Default)]
pub struct WaitingFlow {
    waiting: Waiting,
    visit: Visit<Spot>,
    /// 설정에서 읽어 둔 단축키. 설정을 저장할 때 다시 읽는다.
    pub(crate) chord: KeyChord,
    /// 지난 확인 때 열려 있던 터미널과 그 데몬. 여기서 사라진 것이 닫힌 터미널이다.
    known: BTreeMap<u32, String>,
    /// 들른 터미널이 있는 창이 활성이 된 것을 보았는지.
    has_arrived: bool,
}

impl WaitingFlow {
    pub(crate) fn new(chord: KeyChord) -> Self {
        Self { chord, ..Self::default() }
    }

    /// 기다리는 터미널 수.
    pub(crate) fn n_waiting(&self) -> usize {
        self.waiting.n_waiting()
    }

    /// 탭의 터미널 `old`가 데몬 `daemon`의 새 터미널 `new`로 바뀌었다(계정 전환). 닫고 새로 연 것으로 보이지 않게 번호를 옮긴다.
    /// 새 터미널은 새 에이전트라 옛 기다림 기록(이유·답한 표시)은 버리고 다음 확인에서 새로 기록한다.
    pub(crate) fn replace_terminal(
        &mut self,
        old: u32,
        new: u32,
        daemon: &str,
    ) {
        self.waiting.forget(old);
        self.waiting.forget(new);
        if self.known.remove(&old).is_some() {
            self.known.insert(new, daemon.to_string());
        }
        self.visit.replace_terminal(old, new, |origin| origin.replace_terminal(old, new));
    }
}

/// 누른 키를 단축키 판정 값으로 옮긴다. `key`는 `platform_keys::shortcut_key`를 거친 이름이다.
pub(crate) fn key_input<'a>(
    keystroke: &'a Keystroke,
    key: &'a str,
) -> KeyInput<'a> {
    KeyInput {
        key,
        key_char: keystroke.key_char.as_deref(),
        control: keystroke.modifiers.control,
        shift: keystroke.modifiers.shift,
        alt: keystroke.modifiers.alt,
        command: keystroke.modifiers.platform,
    }
}

impl WorkWindow {
    fn waiting_now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// 주기 확인: 터미널의 신호·안 본 표시와 새 알림(`alerted`)을 기록하고, 들르는 중이면 답했는지 보아 때가 되면 돌아간다.
    /// 단추의 수가 달라져 다시 그려야 하면 true다.
    pub(crate) fn poll_waiting(
        &mut self,
        alerted: &[u32],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let n_before = self.waiting_flow.n_waiting();
        let now = self.waiting_now();
        for tab in self.workspace.tabs() {
            let state = tab.content.session.grid.shared.state.lock().unwrap().clone();
            let signal = state.as_ref().and_then(|state| state.signal.as_ref());
            self.waiting_flow.waiting.observe(
                tab.id,
                signal.map(|signal| signal.state),
                signal.and_then(|signal| signal.kind.as_deref()),
                self.done.is_unseen(tab.id),
                state.as_ref().is_some_and(|state| state.is_agent),
                now,
            );
        }
        for id in alerted {
            self.waiting_flow.waiting.note_alert(*id, now);
        }
        if let Some(origin) = self.sync_visit(window) {
            self.return_by_itself(origin, window, cx);
        }
        self.note_visited_signal(now);
        if let Some(origin) = self.waiting_flow.visit.tick(now) {
            self.return_by_itself(origin, window, cx);
        }
        self.waiting_flow.n_waiting() != n_before
    }

    /// 들르기를 지금 화면에 맞춘다: 닫힌 터미널을 잊고, 없어진 출발 자리와 사용자가 직접 옮긴 것을 반영한다.
    /// 들른 터미널이 닫혔으면 돌아갈 자리를 돌려준다.
    fn sync_visit(
        &mut self,
        window: &Window,
    ) -> Option<Spot> {
        // 닫힘이 옮김보다 먼저다. 들른 터미널을 닫으면 선택이 이웃으로 옮겨 가, 순서가 반대면 직접 옮긴 것으로 보인다.
        let open: BTreeMap<u32, String> =
            self.workspace.tabs().iter().map(|tab| (tab.id, tab.daemon.clone())).collect();
        let closed = closed_terminals(&self.waiting_flow.known, &open);
        self.waiting_flow.known = open;
        let mut back = None;
        for id in &closed {
            self.waiting_flow.waiting.forget(*id);
            if let Some(Step::Back(origin)) = self.waiting_flow.visit.close_terminal(*id) {
                back = Some(origin);
            }
        }
        // 출발한 터미널도 함께 닫혔으면 돌아갈 곳이 없다. 같은 번호를 새 터미널이 받았을 수 있어 번호로는 찾지 않는다.
        let back = back.filter(|origin: &Spot| !origin.terminal.is_some_and(|id| closed.contains(&id)));
        if let Some(origin) = self.waiting_flow.visit.origin().cloned()
            && self.is_spot_gone(&origin)
        {
            self.waiting_flow.visit.close_origin(&origin);
        }
        if let Some((current, _)) = self.waiting_flow.visit.current() {
            let mut here = Whereabouts {
                current,
                is_current_detached: self.workspace.is_detached(current),
                selected: self.workspace.selected(),
                is_file_active: self.file_active(),
                active_window: self.active_paddock_window(window),
                has_arrived: self.waiting_flow.has_arrived,
            };
            here.has_arrived |= here.is_arriving();
            self.waiting_flow.has_arrived = here.has_arrived;
            if !here.is_still_there() {
                self.waiting_flow.visit.leave();
            }
        }
        back
    }

    fn note_visited_signal(
        &mut self,
        now: u64,
    ) {
        if let Some((current, _)) = self.waiting_flow.visit.current() {
            let signal = terminal_state(self, current).and_then(|state| state.signal).map(|signal| signal.state);
            self.waiting_flow.visit.note_signal(current, signal, now);
        }
    }

    /// 사용자가 터미널 `id`에 넣은 입력. 답했는지와 복귀를 취소할지가 여기에 달려 있다.
    pub(crate) fn note_terminal_input(
        &mut self,
        id: u32,
        input: InputKind,
        cx: &mut Context<Self>,
    ) {
        let n_before = self.waiting_flow.n_waiting();
        let now = self.waiting_now();
        let reports_status = terminal_state(self, id).is_some_and(|state| state.signal.is_some());
        self.waiting_flow.waiting.note_input(id, input);
        self.waiting_flow.visit.note_input(id, input, reports_status, now);
        if self.waiting_flow.n_waiting() != n_before {
            cx.notify();
        }
    }

    /// 본 창에서 지금 보는 자리.
    pub(crate) fn main_spot(&self) -> Spot {
        let file = self
            .file_active()
            .then(|| self.workspace.view_key().zip(self.selected_file_key()))
            .flatten()
            .map(|(group, key)| FileSpot::Pane { group, key });
        Spot { terminal: self.workspace.selected(), file, main: None }
    }

    /// 여는 동작: 다음으로 기다리는 터미널로 간다. 들르는 중이고 남은 곳이 없으면 출발한 자리로 돌아간다.
    /// `origin`은 누른 창에서 보고 있던 자리다. 메뉴나 대화 창이 열려 있으면 아무 일도 없다.
    pub(crate) fn go_to_waiting(
        &mut self,
        origin: Spot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_dialog_open() {
            // 들른 터미널을 닫은 직후의 누름이면 새 곳으로 가지 않고 그 복귀를 한다. `origin`은 닫힌 뒤의 임시 선택이다.
            if let Some(back) = self.sync_visit(window) {
                self.return_to(back, true, window, cx);
            } else {
                self.open_next_waiting(origin, window, cx);
            }
            cx.notify();
        }
    }

    fn open_next_waiting(
        &mut self,
        origin: Spot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let queue = self.waiting_flow.waiting.queue();
        let viewed = origin.viewed_terminal();
        match self.waiting_flow.visit.open(origin, viewed, &queue) {
            Some(Step::Go(id)) => {
                self.waiting_flow.has_arrived = false;
                self.show_terminal(id, window, cx);
                // 들른 직후의 신호를 기억해야, 다음 확인 전에 누른 Enter도 지금 상태로 판정한다.
                self.note_visited_signal(self.waiting_now());
            }
            Some(Step::Back(origin)) => self.return_to(origin, true, window, cx),
            None => {}
        }
    }

    /// 사용자가 누르지 않은 복귀. 무언가 열려 있거나 끄는 중이면 돌아가지 않고, 다른 앱을 쓰는 중이면 창을 앞으로 가져오지 않는다.
    fn return_by_itself(
        &mut self,
        origin: Spot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_busy = self.is_dialog_open()
            || self.find.is_some()
            || (self.search.open && self.search_input_focused(window, cx))
            || self.tab_drag.is_some()
            || self.file_drag.is_some()
            || self.workspace.tabs().iter().any(|tab| tab.content.view.read(cx).is_menu_open())
            || self
                .detached_windows
                .values()
                .chain(self.detached_file_windows.values())
                .any(|handle| handle.view.read(cx).is_busy());
        if !is_busy {
            let bring_forward = self.active_paddock_window(window) != ActiveWindow::None;
            self.return_to(origin, bring_forward, window, cx);
            cx.notify();
        }
    }

    /// 출발한 자리로 화면을 되돌린다. `bring_forward`가 거짓이면 창을 앞으로 가져오지 않는다.
    ///
    /// 분리 창에서 시작했으면 본 창의 선택을 먼저 되돌리고(그 자리가 없어졌으면 그대로 둔다) 분리 창을 앞으로 가져온다.
    fn return_to(
        &mut self,
        origin: Spot,
        bring_forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match origin.main.clone() {
            Some(main) => {
                let is_main_gone =
                    main.terminal.is_some_and(|id| self.workspace.tab(id).is_none()) || self.is_spot_gone(&main);
                if !is_main_gone {
                    self.show_spot(*main, false, window, cx);
                }
                match (origin.terminal, origin.file) {
                    // 떼어 낸 터미널을 고르면 방금 되돌린 본 창의 선택이 바뀌므로 창만 앞으로 가져온다.
                    (Some(id), _) if self.workspace.is_detached(id) => {
                        if bring_forward {
                            self.activate_detached(id, cx);
                        }
                    }
                    // 그 사이 본 창으로 되돌린 터미널은 본 창의 터미널처럼 고른다.
                    (terminal, file) => self.show_spot(Spot { terminal, file, main: None }, bring_forward, window, cx),
                }
            }
            None => self.show_spot(origin, bring_forward, window, cx),
        }
    }

    /// 자리 하나의 터미널과 파일을 고른다.
    fn show_spot(
        &mut self,
        origin: Spot,
        bring_forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = origin.terminal {
            if bring_forward {
                self.show_terminal(id, window, cx);
            } else {
                self.select_tab(id, window, cx);
            }
        }
        match origin.file {
            Some(FileSpot::Pane { group, key }) => {
                let index = self
                    .workspace
                    .files()
                    .get(&group)
                    .and_then(|pane| pane.tabs.iter().position(|tab| tab.key() == key));
                if let Some(index) = index {
                    self.activate_tab(TabRef::File(index));
                    self.focus_selected(window, cx);
                    self.persist();
                }
            }
            Some(FileSpot::Window { key }) if bring_forward => self.activate_detached_file(&key, cx),
            Some(FileSpot::Window { .. }) | None => {}
        }
    }

    fn is_spot_gone(
        &self,
        spot: &Spot,
    ) -> bool {
        match &spot.file {
            Some(FileSpot::Pane { group, key }) => {
                let is_open =
                    self.workspace.files().get(group).is_some_and(|pane| pane.tabs.iter().any(|tab| tab.key() == *key));
                !is_open || spot.terminal.is_some_and(|id| self.workspace.tab(id).is_none())
            }
            Some(FileSpot::Window { key }) => !self.workspace.is_file_detached(key),
            // 출발한 터미널이 닫히는 것은 들르기가 스스로 안다.
            None => false,
        }
    }

    fn active_paddock_window(
        &self,
        window: &Window,
    ) -> ActiveWindow {
        let detached_terminal =
            self.detached_windows.iter().find(|(_, handle)| handle.shared.active.get()).map(|(id, _)| *id);
        if window.is_window_active() {
            ActiveWindow::Main
        } else if let Some(id) = detached_terminal {
            ActiveWindow::Terminal(id)
        } else if self.detached_file_windows.values().any(|handle| handle.shared.active.get()) {
            ActiveWindow::File
        } else {
            ActiveWindow::None
        }
    }

    /// 키와 누름을 먼저 받는 것(메뉴·대화 창·빠른 설정·사용량 목록)이 열려 있는지.
    fn is_dialog_open(&self) -> bool {
        self.menu.is_some() || self.overlay != Overlay::None || self.quick.open || self.usage_popup.is_some()
    }

    /// 빠른 설정의 단축키 단추: 새 키를 기다리기 시작한다.
    pub(crate) fn start_shortcut_recording(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quick.recording = Some(Recording::default());
        self.quick.expanded = None;
        // 편집기에 키 입력이 남아 있으면 편집기의 키 연결이 누른 키를 먼저 가져간다.
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// 새 단축키를 기다리는 중에 누른 키 하나를 처리한다.
    pub(crate) fn record_shortcut(
        &mut self,
        input: &KeyInput<'_>,
        cx: &mut Context<Self>,
    ) {
        match recorded(input, ShortcutScheme::NATIVE) {
            Recorded::Cancel => self.quick.recording = None,
            Recorded::Save(setting) => {
                self.quick.recording = None;
                self.apply_setting(key::NEXT_WAITING_SHORTCUT, Value::String(setting), cx);
            }
            Recorded::Refuse(message) => self.quick.recording = Some(Recording { message: Some(message) }),
        }
        cx.notify();
    }
}

/// 탭 줄 오른쪽 끝의 waiting 단추. `body_width`는 탭 줄이 놓인 본문의 폭(창 px)이다.
pub(crate) fn waiting_button_view(
    window_view: &WorkWindow,
    body_width: f32,
    cx: &mut Context<WorkWindow>,
) -> Stateful<Div> {
    let palette = colors();
    let text = button_text(
        window_view.waiting_flow.n_waiting(),
        body_width / scaled(1.0),
        &window_view.waiting_flow.chord,
        ShortcutScheme::NATIVE,
    );
    let button = div()
        .id("next-waiting")
        .flex_none()
        .h(zpx(waiting_button::HEIGHT))
        .mb(zpx(tab::ADD_MARGIN_BOTTOM))
        .ml(zpx(waiting_button::MARGIN_LEFT))
        .px(zpx(waiting_button::PADDING_X))
        .flex()
        .flex_row()
        .items_center()
        .gap(zpx(waiting_button::GAP))
        .rounded(zpx(waiting_button::RADIUS))
        .border_1()
        .border_color(hsla(palette.control_border))
        .bg(hsla(palette.control_bg))
        .text_size(zpx(waiting_button::TEXT_SIZE))
        .text_color(hsla(if text.is_dim { palette.fg_muted } else { palette.fg }))
        .cursor_pointer()
        .hover(|style| style.bg(hsla(colors().hover_bg)))
        .tooltip(crate::usage::bar::tooltip(
            "Go to the next waiting terminal. While visiting with none left, go back to where you were.".to_string(),
        ))
        .child(
            div()
                .flex_none()
                .w(zpx(waiting_button::DOT_SIZE))
                .h(zpx(waiting_button::DOT_SIZE))
                .rounded(zpx(waiting_button::DOT_SIZE / 2.0))
                .bg(hsla(if text.is_dim { palette.fg_muted } else { palette.warning })),
        )
        .child(text.count)
        .children(text.shortcut.map(|shortcut| {
            div().text_size(zpx(waiting_button::SHORTCUT_TEXT_SIZE)).text_color(hsla(palette.fg_muted)).child(shortcut)
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                // 탭 줄 빈 자리의 누름(탭 줄 초점)으로 번지지 않게 한다.
                cx.stop_propagation();
                this.go_to_waiting(this.main_spot(), window, cx);
            }),
        );
    if text.is_dim { button.opacity(waiting_button::DIM_OPACITY) } else { button }
}
