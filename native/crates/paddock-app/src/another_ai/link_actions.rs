//! 의견의 답을 원래 터미널로 돌려보내는 동작: 대상 터미널의 기록 확인, 돌려보낼 글 만들기.
//!
//! 글은 메모리에만 두고 로그에 남기지 않는다. 입력 줄에 놓기만 하고 Enter는 보내지 않는다.
use std::sync::atomic::Ordering;

use gpui_kit::{Context, Window};
use paddock_core::agent_provider::Providers;
use paddock_core::another_ai::placement::is_resting;

use super::context::read_turns;
use super::held::{Held, HeldKind, agent_now_of};
use super::link::{is_unreadable_tool, n_turns_ready, return_text, selection_return_text};
use super::read::turns_source_of;
use crate::window_view::WorkWindow;
use crate::work::list_view::terminal_state;

/// 연결의 대상 터미널에서 지금 보일 단추.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackButton {
    /// 대상의 기록에 돌려보낼 답이 있다.
    Answer,
    /// 기록에서 답을 찾지 못해, 터미널에서 고른 글을 보낼 수 있다.
    Selection,
    /// 기록을 읽을 수 없는 도구라 고른 글이 있어야만 보낼 수 있다(지금은 고른 글이 없다).
    NeedsSelection,
}

impl WorkWindow {
    /// 터미널 `id`에 걸린 연결의 단추. 연결이 없거나 아직 보낼 것이 없으면 None이다.
    pub(crate) fn back_button_of(
        &self,
        id: u32,
    ) -> Option<BackButton> {
        let link = self.links.get(id)?;
        let has_selection = self.selection_of(id).is_some();
        // 일하는 중인 대상의 기록은 끝난 답인지 알 수 없어 `Send answer`는 쉬는 중에만 뜬다.
        let is_target_resting = terminal_state(self, id).is_some_and(|state| is_resting(&agent_now_of(&state)));
        if link.n_turns_ready > 0 && is_target_resting {
            Some(BackButton::Answer)
        } else if has_selection {
            Some(BackButton::Selection)
        } else if link.is_unreadable {
            Some(BackButton::NeedsSelection)
        } else {
            None
        }
    }

    /// 터미널 `id`의 화면에서 지금 고른 글. 찾기 띠가 그 터미널에서 열려 있는 동안의 강조는 고른 글이 아니다.
    pub(crate) fn selection_of(
        &self,
        id: u32,
    ) -> Option<String> {
        let is_finding = self.find.as_ref().is_some_and(|bar| bar.terminal == id);
        self.workspace
            .tab(id)
            .filter(|_| !is_finding)
            .and_then(|tab| tab.content.session.grid.shown_text())
            .filter(|text| !text.trim().is_empty())
    }

    /// 대상 터미널마다 기록을 다시 읽어야 하는지 보고, 그렇다면 뒤에서 한 번 읽어 돌려보낼 답이 있는지 알아 둔다.
    ///
    /// 쉬는 중이고 상태가 바뀐 대상만 읽는다(일하는 동안은 읽지 않는다). 본문은 읽은 개수만 남기고 버린다.
    pub(crate) fn pump_links(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        for id in self.links.ids() {
            let Some(state) = terminal_state(self, id) else { continue };
            let Some((version, shell, distribution)) = self.workspace.tab(id).map(|tab| {
                (
                    tab.content.session.grid.shared.state_version.load(Ordering::Relaxed),
                    tab.content.session.shell.clone(),
                    tab.content.session.wsl_distribution.clone(),
                )
            }) else {
                continue;
            };
            let is_resting_now = is_resting(&agent_now_of(&state));
            let Some(link) = self.links.get_mut(id).filter(|link| link.wants_read(version, is_resting_now)) else {
                continue;
            };
            link.begin_read(version);
            let marker = link.seed.marker.clone();
            cx.spawn(async move |this, cx| {
                // 기록 파일을 못 찾았으면 바깥 None, 파일을 못 읽었으면 안쪽 None이다. 바깥 None이 읽을 수 없는 도구라는 뜻인지는
                // 도구가 정한다(막 연 터미널은 기록 파일이 아직 없을 뿐이다).
                let read = cx
                    .background_executor()
                    .spawn(async move {
                        turns_source_of(&state, &shell, distribution.as_deref())
                            .map(|source| read_turns(&source).map(|turns| n_turns_ready(&turns, &marker)))
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(link) = this.links.get_mut(id) {
                        link.is_unreadable = is_unreadable_tool(&link.target_provider, read.is_some());
                        link.finish_read(read.flatten());
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    /// 탭 줄의 `Send answer to …` 단추: 대상의 기록에서 돌려보낼 글을 읽어 원래 터미널에 붙일 글로 들고 있는다.
    pub(crate) fn send_answer_back(
        &mut self,
        target: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(link) = self.links.get(target).cloned() else { return };
        let Some(state) = terminal_state(self, target) else { return };
        if !is_resting(&agent_now_of(&state)) {
            let tool = Providers::find(&link.target_provider).map_or("The AI", |provider| provider.title);
            self.status = Some(format!("{tool} is still working. Wait for it to finish."));
            cx.notify();
            return;
        }
        let (shell, distribution) = self
            .workspace
            .tab(target)
            .map(|tab| (tab.content.session.shell.clone(), tab.content.session.wsl_distribution.clone()))
            .unwrap_or_default();
        cx.spawn_in(window, async move |this, cx| {
            let text = cx
                .background_executor()
                .spawn(async move {
                    let turns = turns_source_of(&state, &shell, distribution.as_deref())
                        .and_then(|source| read_turns(&source))?;
                    return_text(&link, &turns)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match text {
                Some(text) => this.hold_answer_for_origin(target, text, window, cx),
                None => {
                    this.status = Some(
                        "The answer could not be read. Select it in the terminal, then use Send selection.".to_string(),
                    );
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 탭 줄의 `Send selection to …` 단추: 대상 터미널에서 고른 글을 돌려보낼 글로 들고 있는다.
    pub(crate) fn send_selection_back(
        &mut self,
        target: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(link) = self.links.get(target).cloned() else { return };
        match self.selection_of(target) {
            Some(selection) => {
                let text = selection_return_text(&link, &selection);
                self.hold_answer_for_origin(target, text, window, cx);
            }
            None => {
                self.status = Some("Select the answer in the terminal first.".to_string());
                cx.notify();
            }
        }
    }

    /// 돌려보낼 글을 원래 터미널에 붙이려고 들고, 그 터미널을 보이고, 연결을 끝낸다.
    fn hold_answer_for_origin(
        &mut self,
        target: u32,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(origin) = self.links.get(target).map(|link| link.origin) else { return };
        if self.open_terminal_name(origin).is_none() {
            self.links.take(target);
            self.status = Some("The original terminal is closed. Nothing was sent.".to_string());
        } else if self.held.get(origin).is_some() {
            // 원래 터미널이 아직 붙이지 않은 글을 들고 있으면 덮어쓰지 않는다. 연결은 남아 있어 그 글을 처리한 뒤 다시 보낼 수 있다.
            self.status = Some(
                "The original terminal still holds a text that was not pasted. Paste or discard it first.".to_string(),
            );
        } else if let Some(link) = self.links.take(target) {
            let from_title = self.workspace.name(target).to_string();
            self.held.hold(origin, Held::new(text, HeldKind::Answer, from_title, link.origin_provider, false));
            self.show_terminal(origin, window, cx);
        }
        cx.notify();
    }
}
