//! 들고 있는 글을 붙이는 동작: 판정이 허락할 때 스스로 붙이기, 단추로 붙이기, 버리기.
//!
//! 글은 입력 줄에 놓기만 하고 Enter는 보내지 않는다. 본문은 로그에 남기지 않는다.
use gpui_kit::Context;
use paddock_core::another_ai::answer_text::paste_safe;
use paddock_core::another_ai::placement::{AgentNow, Hold, PasteDecision, paste_decision};

use super::held::{CLOSED_TEXT, HeldKind, agent_now_of, not_wrapped_text, placed_text};
use crate::window_view::WorkWindow;
use crate::work::list_view::terminal_state;

impl WorkWindow {
    /// 지금 보는 터미널에 붙이려고 들고 있는 글의 종류. 없으면 None이다.
    pub(crate) fn held_kind_of_focused(&self) -> Option<(u32, HeldKind)> {
        self.focused_terminal().and_then(|id| self.held.get(id).map(|held| (id, held.kind)))
    }

    /// 터미널이 탭에서 빠질 때 그 터미널에 붙이려던 글을 버리고, 글이 있었으면 알린다.
    pub(crate) fn forget_held(
        &mut self,
        id: u32,
    ) {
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
            let text = self.held.get(id).map(|held| held.text.as_str()).unwrap_or_default();
            let is_sent = view.update(cx, |view, cx| {
                view.paste_prepared(
                    |is_wrapped| {
                        decision = paste_decision(&now, &provider, is_watched, is_wrapped, is_new_terminal);
                        if decision == PasteDecision::PasteNow { paste_safe(text, true) } else { String::new() }
                    },
                    cx,
                )
            });
            if is_sent {
                self.held.take(id);
                self.status = Some(placed_text(kind, &from_title));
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
        cx: &mut Context<Self>,
    ) {
        let Some(held) = self.held.get(id).cloned() else { return };
        let tool = paddock_core::account_profile::provider_name(&held.provider).unwrap_or("The tool");
        let view = self.open_terminal_name(id).and_then(|_| self.workspace.tab(id)).map(|tab| tab.content.view.clone());
        let mut is_wrapped_seen = true;
        let is_sent = view.is_some_and(|view| {
            view.update(cx, |view, cx| {
                view.paste_prepared(
                    |is_wrapped| {
                        is_wrapped_seen = is_wrapped;
                        if is_wrapped { paste_safe(&held.text, true) } else { String::new() }
                    },
                    cx,
                )
            })
        });
        if is_sent {
            self.held.take(id);
            self.status = Some(placed_text(held.kind, &held.from_title));
        } else if !is_wrapped_seen {
            self.status = Some(not_wrapped_text(tool));
        } else {
            self.status = Some(format!("The {} was not sent.", held.kind.noun()));
        }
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
    }

    /// 탭 줄의 `×` 단추: 들고 있는 글을 붙이지 않고 버린다.
    pub(crate) fn discard_held(
        &mut self,
        id: u32,
        cx: &mut Context<Self>,
    ) {
        if self.held.take(id).is_some() {
            cx.notify();
        }
    }
}
