//! 들고 있는 글을 붙이고 실행하는 동작: 판정이 허락할 때 스스로 보내기, 단추로 보내기, 버리기.
//!
//! 브래킷 붙여넣기로 본문을 넣은 뒤 짧은 지연을 두고 Enter(`\r`)를 따로 보낸다. 본문은 로그에 남기지 않는다.
use std::time::Duration;

use gpui_kit::{Context, Window};
use paddock_core::another_ai::answer_text::paste_safe;
use paddock_core::another_ai::placement::{AgentNow, Hold, PasteDecision, auto_enter_delay_ms, paste_decision};

use super::held::{
    CLOSED_TEXT, HeldKind, PlacedNotice, agent_not_wrapped_text, agent_now_of, not_wrapped_text, placed_text,
};
use crate::window_view::WorkWindow;
use crate::work::list_view::terminal_state;

impl WorkWindow {
    /// 지금 보는 터미널에 붙이려고 들고 있는 글의 종류. 없으면 None이다.
    pub(crate) fn held_kind_of_focused(&self) -> Option<(u32, HeldKind)> {
        self.focused_terminal().and_then(|id| self.held.get(id).map(|held| (id, held.kind)))
    }

    /// 글을 보냈다고 상태 줄에 알리고, 짧은 지연 뒤 Enter(`\r`)를 따로 보낸다.
    fn finish_sent_held(
        &mut self,
        id: u32,
        byte_len: usize,
        kind: HeldKind,
        from_title: &str,
        cx: &mut Context<Self>,
    ) {
        self.announce_placed(id, kind, from_title);
        let delay = Duration::from_millis(auto_enter_delay_ms(byte_len));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                let view = this
                    .open_terminal_name(id)
                    .and_then(|_| this.workspace.tab(id))
                    .map(|tab| tab.content.view.clone());
                if let Some(view) = view {
                    view.update(cx, |view, cx| view.send_enter(cx));
                }
            });
        })
        .detach();
    }

    /// 글을 보냈다고 상태 줄에 알리고, 그 터미널이 실행을 시작하면 지울 수 있게 기억한다.
    fn announce_placed(
        &mut self,
        id: u32,
        kind: HeldKind,
        from_title: &str,
    ) {
        let text = placed_text(kind, from_title);
        let signal = terminal_state(self, id).and_then(|state| state.signal).map(|signal| signal.state);
        self.placed_notice = Some(PlacedNotice::new(id, text.clone(), signal));
        self.status = Some(text);
    }

    /// 기억한 "놓았다" 안내를 잊고, 상태 줄이 아직 그 안내와 똑같으면 상태 줄도 비운다. 상태 줄을 비웠으면 true다.
    fn clear_placed_notice(&mut self) -> bool {
        let is_shown = self.placed_notice.take().is_some_and(|notice| notice.is_shown(self.status.as_deref()));
        if is_shown {
            self.status = None;
        }
        is_shown
    }

    /// 놓은 글을 그 터미널이 실행하기 시작했으면(직접 신호가 `working`으로 바뀜) "Press Enter to run it" 안내를 지운다. 상태가 바뀌었으면 true다.
    pub(crate) fn pump_placed_notice(&mut self) -> bool {
        let terminal = self.placed_notice.as_ref().map(|notice| notice.terminal);
        let signal =
            terminal.and_then(|id| terminal_state(self, id)).and_then(|state| state.signal).map(|signal| signal.state);
        let is_started = self.placed_notice.as_mut().is_some_and(|notice| notice.on_signal(signal));
        is_started && self.clear_placed_notice()
    }

    /// 터미널이 탭에서 빠질 때 그 터미널에 붙이려던 글을 버리고, 글이 있었으면 알린다. 그 터미널에 글을 놓았다는 안내도 거둔다.
    pub(crate) fn forget_held(
        &mut self,
        id: u32,
    ) {
        if self.placed_notice.as_ref().is_some_and(|notice| notice.terminal == id) {
            self.clear_placed_notice();
        }
        if self.held.take(id).is_some() {
            self.status = Some(CLOSED_TEXT.to_string());
        }
    }

    /// 들고 있는 글마다 붙여도 되는지 판정하고, 되면 입력 줄에 놓는다. 상태가 바뀌었으면 true다.
    ///
    /// 터미널이 닫혔거나 프로그램이 끝났으면 글을 버리고 알린다. 붙이지 못하는 이유는 바뀔 때만 상태 줄에 알린다.
    /// 판정과 붙이기는 붙여넣기 감싸기를 한 번 읽는 같은 자리에서 한다(판정과 붙이는 사이에 감싸기가 바뀌지 않게).
    pub(crate) fn pump_held(
        &mut self,
        watching: &[u32],
        cx: &mut Context<Self>,
    ) -> bool {
        let mut changed = false;
        for id in self.held.ids() {
            // 본문(최대 약 8만 자)은 붙일 때만 읽는다. 판정마다 복사하지 않는다.
            let Some((kind, from_title, provider, is_new_terminal)) = self
                .held
                .get(id)
                .map(|held| (held.kind, held.from_title.clone(), held.provider.clone(), held.is_new_terminal))
            else {
                continue;
            };
            let view =
                self.open_terminal_name(id).and_then(|_| self.workspace.tab(id)).map(|tab| tab.content.view.clone());
            let Some(view) = view else {
                self.held.take(id);
                self.status = Some(CLOSED_TEXT.to_string());
                changed = true;
                continue;
            };
            let state = terminal_state(self, id);
            let unknown = AgentNow { is_agent: false, program: None, signal: None, activity: None };
            let now = state.as_ref().map_or(unknown, agent_now_of);
            let is_watched = watching.contains(&id);
            let mut decision = PasteDecision::Hold(Hold::Starting);
            let mut sent_len = 0usize;
            let text = self.held.get(id).map(|held| held.text.as_str()).unwrap_or_default();
            let is_sent = view.update(cx, |view, cx| {
                view.paste_prepared(
                    |is_wrapped| {
                        decision = paste_decision(&now, &provider, is_watched, is_wrapped, is_new_terminal);
                        if decision == PasteDecision::PasteNow {
                            let prepared = paste_safe(text, true);
                            sent_len = prepared.len();
                            prepared
                        } else {
                            String::new()
                        }
                    },
                    cx,
                )
            });
            if is_sent {
                self.held.take(id);
                self.finish_sent_held(id, sent_len, kind, &from_title, cx);
                changed = true;
            } else if let PasteDecision::Hold(hold) = decision
                && let Some(text) = self.held.note_hold(id, hold)
            {
                self.status = Some(text);
                changed = true;
            }
        }
        changed
    }

    /// 탭 줄의 `Paste …` 단추: 지금 보는 터미널의 들고 있는 글을 판정과 무관하게 입력 줄에 놓는다.
    ///
    /// 사용자가 화면을 보고 정한 것이므로 붙여넣기 감싸기가 꺼져 있을 때만 거부한다(줄마다 실행되기 때문이다).
    pub(crate) fn paste_held(
        &mut self,
        id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(held) = self.held.get(id).cloned() else { return };
        let tool = paddock_core::account_profile::provider_name(&held.provider).unwrap_or("The tool");
        let view = self.open_terminal_name(id).and_then(|_| self.workspace.tab(id)).map(|tab| tab.content.view.clone());
        let mut is_wrapped_seen = true;
        let mut sent_len = 0usize;
        let is_sent = view.is_some_and(|view| {
            view.update(cx, |view, cx| {
                view.paste_prepared(
                    |is_wrapped| {
                        is_wrapped_seen = is_wrapped;
                        if is_wrapped {
                            let prepared = paste_safe(&held.text, true);
                            sent_len = prepared.len();
                            prepared
                        } else {
                            String::new()
                        }
                    },
                    cx,
                )
            })
        });
        if is_sent {
            self.held.take(id);
            self.finish_sent_held(id, sent_len, held.kind, &held.from_title, cx);
        } else if !is_wrapped_seen {
            // 에이전트가 앞에 떠 있는데 감싸기가 꺼져 있으면 도구를 다시 켜라고, 아직 없으면 먼저 띄우라고 알린다.
            let is_agent_in_front = terminal_state(self, id)
                .is_some_and(|state| state.is_agent && state.program.as_deref() == Some(held.provider.as_str()));
            self.status = Some(if is_agent_in_front { agent_not_wrapped_text(tool) } else { not_wrapped_text(tool) });
        } else {
            self.status = Some(format!("The {} was not sent.", held.kind.noun()));
        }
        // 단추를 눌러도 키 입력은 터미널에 남는다: 안내가 말하는 Enter가 그 터미널로 간다.
        self.focus_selected(window, cx);
        cx.notify();
    }

    /// 같은 대화를 이어 열어 터미널 번호가 바뀌면 그 터미널의 들고 있는 글과 연결을 새 번호로 옮긴다.
    /// 옛 번호가 지워질 때 함께 버려지지 않도록, 번호를 바꾸기 전에 부른다.
    pub(crate) fn move_another_ai_state(
        &mut self,
        old: u32,
        new: u32,
    ) {
        self.held.move_terminal(old, new);
        self.links.move_terminal(old, new);
        self.watchdogs.move_terminal(old, new);
        if let Some(notice) = &mut self.placed_notice {
            notice.move_terminal(old, new);
        }
    }

    /// 탭 줄의 `×` 단추: 들고 있는 글을 붙이지 않고 버린다.
    pub(crate) fn discard_held(
        &mut self,
        id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.held.take(id).is_some() {
            cx.notify();
        }
        // 단추를 눌러도 키 입력은 터미널에 남는다.
        self.focus_selected(window, cx);
    }
}
