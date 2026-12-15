//! Use another AI 창 동작: 열기, 작업 스레드가 읽은 값 채우기, 고르기, 보내기.
use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::{AppContext, Context, Entity, Window};
use paddock_core::agent_account::Runtime;
use paddock_core::agent_provider::Providers;
use paddock_core::another_ai::placement::{Candidate, find_target, is_resting};
use paddock_core::another_ai::views::marker_text;
use paddock_core::menu_nav::{MenuNav, NavKey};
use paddock_core::work_model::new_terminal_place;
use paddock_protocol::message::TerminalState;

use super::context::{read_git_diff, read_turns, turns_read_of};
use super::dialog::UseAnotherAiState;
use super::dialog_model::{Account, DialogModel, LinkSeed, Origin, RowView, Share, Start, Target, Task, TurnsRead};
use super::held::{Held, HeldKind, agent_now_of};
use super::link::Link;
use super::read::{read_start, turns_source_of};
use super::store::AnotherAiStore;
use crate::accounts::switch_job::source_of;
use crate::agent_view::account_label;
use crate::app_log;
use crate::window_view::{Overlay, WorkWindow};
use crate::work::list_view::terminal_state;

/// 글 칸이 글에 맞춰 늘어나는 줄 수. 이보다 길면 칸 안에서 스크롤한다.
const TEXT_LINES: (usize, usize) = (2, 6);

/// 끝난 답을 찾지 못했을 때 기록을 다시 읽는 횟수와 간격. 터미널이 쉬는 중으로 바뀐 직후에는 마지막 답이
/// 기록 파일에 아직 쓰이지 않았을 수 있어, 합쳐 2초 안팎만 다시 읽고 그친다.
const N_REREADS: usize = 4;
const REREAD_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

/// 한 번 보내는 일에 필요한 값: 어느 터미널의 무엇을 누구에게 어떤 글로 보내는가.
struct Outgoing {
    origin: u32,
    folder: String,
    /// 보낸 창의 의견 글 칸. 열리는 동안 다른 창이 떠도 보낸 그 창만 닫으려고 쥔다.
    token: Entity<TextareaState>,
    target: Target,
    text: String,
    kind: HeldKind,
    /// 의견이면 답을 돌려받을 연결의 씨앗.
    link: Option<LinkSeed>,
}

/// 의견을 묻는 글 끝의 표지에 쓸 무작위 수.
fn random_marker() -> String {
    marker_text(rand::random::<u32>())
}

impl WorkWindow {
    /// 창을 열 수 있는 터미널: 지금 보고 있고 AI 에이전트가 도는 것.
    pub(crate) fn another_ai_terminal(&self) -> Option<(u32, TerminalState)> {
        self.focused_terminal().and_then(|id| terminal_state(self, id).map(|state| (id, state))).filter(|(_, state)| {
            state.is_agent && state.program.as_deref().is_some_and(|program| Providers::find(program).is_some())
        })
    }

    /// `Use another AI`: 창을 열고 계정·기록·git 변경 읽기를 뒤에서 시작한다.
    pub(crate) fn begin_use_another_ai(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((id, state)) = self.another_ai_terminal() else { return };
        let (shell, distribution) = self
            .workspace
            .tab(id)
            .map(|tab| (tab.content.session.shell.clone(), tab.content.session.wsl_distribution.clone()))
            .unwrap_or_default();
        // 폴더를 몰라도 창은 열린다: 같은 대화를 다른 계정으로 이어 여는 일은 폴더가 필요 없다(계정 메뉴와 같다).
        let folder = state.cwd.clone().unwrap_or_default();
        self.settle_composition(window, cx);
        let name = self.workspace.name(id).to_string();
        let tool = state.program.as_deref().and_then(Providers::find).map(|provider| provider.title.to_string());
        let account_name = Some(account_label(Some(&state)))
            .filter(|label| !label.is_empty())
            .or(tool)
            .unwrap_or_else(|| name.clone());
        let origin = Origin {
            name,
            account_name,
            folder: folder.clone(),
            runtime: if shell == "wsl" { Runtime::Wsl } else { Runtime::Native },
            distribution: distribution.clone(),
            provider: state.program.clone(),
            scope: state.account.clone(),
            source: source_of(&state, &shell, distribution.as_deref()),
        };
        // 이 창을 열 때 터미널에서 고른 글. 끝난 답을 기록에서 못 찾을 때 답을 대신한다.
        let selection = self.selection_of(id);
        let is_busy = !is_resting(&agent_now_of(&state));
        let opinion_input = self.new_another_ai_input(Task::Opinion, window, cx);
        let handover_input = self.new_another_ai_input(Task::Handover, window, cx);
        let token = opinion_input.clone();
        let mut model = DialogModel::new(origin.clone(), selection, is_busy);
        if folder.is_empty() {
            // 폴더를 모르면 git 변경을 읽을 곳이 없다.
            model.on_git(None);
        }
        self.another_ai = Some(UseAnotherAiState {
            terminal: id,
            model,
            opinion_input: opinion_input.clone(),
            handover_input,
            list: None,
            is_sending: false,
        });
        self.open_overlay(Overlay::UseAnotherAi, window, cx);
        opinion_input.update(cx, |input, cx| input.focus(window, cx));
        self.usage.refresh(true);
        self.read_another_ai_accounts(origin, token.clone(), window, cx);
        // 기록과 git 변경은 계정 확인과 따로 읽는다. 큰 저장소의 git이 늦어도 보낼 곳은 먼저 보인다.
        if !folder.is_empty() {
            let git_token = token.clone();
            cx.spawn_in(window, async move |this, cx| {
                let diff = cx.background_executor().spawn(async move { read_git_diff(&folder) }).await;
                let _ = this.update_in(cx, |this, _window, cx| {
                    if this.another_ai_is(&git_token)
                        && let Some(dialog) = &mut this.another_ai
                    {
                        dialog.model.on_git(diff);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        // 일하는 중인 터미널의 마지막 글은 끝난 답인지 알 수 없어 읽지 않는다. 쉬는 중이 되면 `pump_another_ai`가 읽는다.
        if !is_busy {
            self.read_another_ai_turns(cx);
        }
    }

    /// 일하는 중에 연 창의 기록을 터미널이 쉬는 중이 된 뒤 한 번 읽기 시작한다(200ms마다 부른다).
    pub(crate) fn pump_another_ai(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        let is_busy = self.another_ai_origin_is_busy();
        let is_due = self.another_ai.as_mut().is_some_and(|dialog| {
            let is_due = dialog.model.needs_turns_read(is_busy);
            if is_due {
                dialog.model.begin_turns_read();
            }
            is_due
        });
        if is_due {
            self.read_another_ai_turns(cx);
            cx.notify();
        }
    }

    /// 원래 터미널의 기록을 뒤에서 읽어 창에 채운다.
    fn read_another_ai_turns(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        let Some((id, token)) = self.another_ai.as_ref().map(|dialog| (dialog.terminal, dialog.opinion_input.clone()))
        else {
            return;
        };
        let Some(state) = terminal_state(self, id) else { return };
        let (shell, distribution) = self
            .workspace
            .tab(id)
            .map(|tab| (tab.content.session.shell.clone(), tab.content.session.wsl_distribution.clone()))
            .unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let mut read = TurnsRead::default();
            for attempt in 0..=N_REREADS {
                if attempt > 0 {
                    cx.background_executor().timer(REREAD_INTERVAL).await;
                }
                let (state, shell, distribution) = (state.clone(), shell.clone(), distribution.clone());
                read = cx
                    .background_executor()
                    .spawn(async move {
                        let source = turns_source_of(&state, &shell, distribution.as_deref());
                        let turns = source.and_then(|source| read_turns(&source));
                        turns.map(|turns| turns_read_of(&turns)).unwrap_or_default()
                    })
                    .await;
                if read.opinion.is_some() {
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| {
                if this.another_ai_is(&token)
                    && let Some(dialog) = &mut this.another_ai
                {
                    dialog.model.on_turns(read);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 일의 글 칸을 만든다: 그 일의 기본 글로 채우고 커서를 글 끝에 둔다. 글이 바뀌면 모델이 쥔 글도 바꾼다.
    fn new_another_ai_input(
        &mut self,
        task: Task,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        let (n_min, n_max) = TEXT_LINES;
        let text = task.default_text().to_string();
        let input = cx.new(|cx| {
            let mut input = TextareaState::new(window, cx).auto_grow(n_min, n_max).placeholder(text.clone());
            input.set_value(text.clone(), window, cx);
            input.set_selected_range(text.len()..text.len(), cx);
            input
        });
        cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, _window, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(dialog) = &mut this.another_ai
                && dialog.input_of(task) == input
            {
                dialog.model.set_text(task, input.read(cx).value().to_string());
                cx.notify();
            }
        })
        .detach();
        input
    }

    /// 이 입력칸이 지금 열린 창의 것인가(닫힌 창의 늦은 결과를 거른다).
    fn another_ai_is(
        &self,
        opinion_input: &Entity<TextareaState>,
    ) -> bool {
        self.overlay == Overlay::UseAnotherAi
            && self.another_ai.as_ref().is_some_and(|dialog| &dialog.opinion_input == opinion_input)
    }

    /// 보낼 곳으로 올릴 계정과 지난 기억을 읽어 채운다.
    fn read_another_ai_accounts(
        &mut self,
        origin: Origin,
        token: Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move { read_start(&origin, &AnotherAiStore::in_native_dir()) })
                .await;
            let _ = this.update_in(cx, |this, _window, cx| {
                if this.another_ai_is(&token)
                    && let Some(dialog) = &mut this.another_ai
                {
                    dialog.model.on_accounts(read.accounts, read.picks);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 원래 터미널이 일하는 중인가(쉬는 중이 아닌가). 터미널이 사라졌어도 그렇다고 본다.
    pub(crate) fn another_ai_origin_is_busy(&self) -> bool {
        self.another_ai
            .as_ref()
            .and_then(|dialog| terminal_state(self, dialog.terminal))
            .is_none_or(|state| !is_resting(&agent_now_of(&state)))
    }

    /// `account`의 계정으로 보낼 수 있는 쉬는 터미널: 원래 터미널과 같은 폴더에 있고, 그 계정이며, 쉬는 중이고,
    /// 붙일 글을 들고 있지 않고, 계정을 바꾸는 중이 아닌 첫 터미널. 없으면 새 터미널을 연다.
    pub(crate) fn resting_terminal_for(
        &self,
        origin: u32,
        target: &Target,
    ) -> Option<u32> {
        let ids = self
            .workspace
            .work()
            .folder_of(origin)
            .map(|key| self.workspace.work().terminals_of(key))
            .unwrap_or_default();
        let states: Vec<(u32, TerminalState)> =
            ids.into_iter().filter_map(|id| terminal_state(self, id).map(|state| (id, state))).collect();
        let candidates: Vec<Candidate> = states
            .iter()
            .map(|(id, state)| Candidate {
                id: *id,
                account: state.account.as_ref(),
                now: agent_now_of(state),
                has_held_text: self.held.get(*id).is_some(),
                is_switching: self.switching.contains(id),
            })
            .collect();
        find_target(&candidates, &target.provider, Some(&target.scope), origin)
    }

    /// 보낼 곳 행. 창이 닫혀 있으면 비어 있다.
    pub(crate) fn another_ai_rows(&self) -> Vec<RowView> {
        let Some(dialog) = &self.another_ai else { return Vec::new() };
        dialog.model.rows(&|account: &Account| {
            let target = Target {
                key: account.key(),
                provider: account.listed.scope.provider.clone(),
                scope: account.listed.scope.clone(),
                name: account.name.clone(),
            };
            self.resting_terminal_for(dialog.terminal, &target).map(|id| self.workspace.name(id).to_string())
        })
    }

    fn change_another_ai(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut UseAnotherAiState),
    ) {
        if let Some(dialog) = &mut self.another_ai {
            change(dialog);
            cx.notify();
        }
    }

    /// 일 카드를 눌렀다. 그 일의 글 칸으로 초점이 옮겨 가고 열린 목록은 닫힌다.
    pub(crate) fn another_ai_choose_task(
        &mut self,
        task: Task,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.change_another_ai(cx, |dialog| {
            dialog.model.choose_task(task);
            dialog.list = None;
        });
        if let Some(dialog) = &self.another_ai {
            dialog.input_of(task).update(cx, |input, cx| input.focus(window, cx));
        }
    }

    /// `Also shared:` 체크를 뒤집는다.
    pub(crate) fn another_ai_toggle_share(
        &mut self,
        share: Share,
        cx: &mut Context<Self>,
    ) {
        self.change_another_ai(cx, |dialog| dialog.model.toggle_share(share));
    }

    /// 보낼 곳 줄을 눌렀다: 목록을 열고(고른 행에 강조) 열려 있으면 닫는다.
    pub(crate) fn another_ai_toggle_list(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        let rows = self.another_ai_rows();
        self.change_another_ai(cx, |dialog| {
            dialog.list = match dialog.list {
                Some(_) => None,
                None => Some(MenuNav { highlight: rows.iter().position(|row| row.is_chosen) }),
            };
        });
    }

    /// 목록을 닫고 글 칸이 있으면(이어 열기가 아니면) 초점을 글 칸으로 돌려 바로 이어 쓸 수 있게 한다.
    pub(crate) fn another_ai_close_list(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.change_another_ai(cx, |dialog| dialog.list = None);
        self.focus_another_ai_text(window, cx);
    }

    /// 글 칸이 보이는 상태(이어 열기가 아님)면 지금 일의 글 칸으로 초점을 옮긴다.
    fn focus_another_ai_text(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.another_ai_rows();
        if let Some(dialog) = &self.another_ai
            && !dialog.model.is_continue(&rows)
        {
            dialog.input_of(dialog.model.task()).update(cx, |input, cx| input.focus(window, cx));
        }
    }

    /// 마우스를 올린 목록 행으로 강조를 옮긴다.
    pub(crate) fn another_ai_hover(
        &mut self,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        if let Some(dialog) = &mut self.another_ai
            && let Some(nav) = &mut dialog.list
            && nav.highlight != Some(index)
        {
            nav.hover(index);
            cx.notify();
        }
    }

    /// 목록의 행을 골라 목록을 닫는다.
    pub(crate) fn another_ai_choose_target(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.another_ai_rows();
        self.change_another_ai(cx, |dialog| {
            dialog.model.choose_target(key, &rows);
            dialog.list = None;
        });
        self.focus_another_ai_text(window, cx);
    }

    /// 창의 키: 목록이 열려 있으면 ↑·↓·Home·End는 강조, Enter는 강조한 행 고르기, Esc는 목록 닫기이고, 닫혀 있으면 Esc가 창을 닫고
    /// Ctrl+Enter(`is_secondary`: macOS는 Cmd+Enter)가 보낸다. 글 칸이 없는 `Continue with`도 키보드로 보낼 수 있게 글 칸 밖에서도 받는다.
    /// 나머지 키(글 칸의 글자와 줄바꿈)는 입력칸이 받는다. 이 창이 키를 받았으면 true다.
    pub(crate) fn another_ai_key(
        &mut self,
        key: &str,
        is_secondary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let rows = self.another_ai_rows();
        let is_list_open = self.another_ai.as_ref().is_some_and(|dialog| dialog.list.is_some());
        let mut is_handled = true;
        if is_list_open {
            if let Some(nav) = NavKey::from_name(key) {
                self.change_another_ai(cx, |dialog| {
                    if let Some(list) = &mut dialog.list {
                        list.step(nav, rows.len());
                    }
                });
            } else if key == "enter" {
                let chosen = self
                    .another_ai
                    .as_ref()
                    .and_then(|dialog| dialog.list)
                    .and_then(|nav| nav.chosen(rows.len()))
                    .and_then(|index| rows.get(index))
                    .map(|row| row.key.clone());
                match chosen {
                    Some(chosen) => self.another_ai_choose_target(&chosen, window, cx),
                    None => self.another_ai_close_list(window, cx),
                }
            } else if key == "escape" {
                self.another_ai_close_list(window, cx);
            } else {
                is_handled = false;
            }
        } else if key == "escape" {
            self.cancel_overlay(window, cx);
        } else if key == "enter" && is_secondary {
            self.commit_another_ai(window, cx);
        } else {
            is_handled = false;
        }
        is_handled
    }

    /// 입력칸의 지금 글을 모델에 옮긴다. 한글 조합 중인 글자는 `Change` 사건을 내지 않아, 보내기 직전에 입력칸에서 직접 읽는다.
    fn sync_another_ai_text(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        if let Some(dialog) = &mut self.another_ai {
            for task in [Task::Opinion, Task::Handover] {
                let text = dialog.input_of(task).read(cx).value().to_string();
                dialog.model.set_text(task, text);
            }
        }
    }

    /// 보낸 그 창(`token`은 그 창의 의견 글 칸)이 아직 열려 있을 때만 닫는다. 이미 닫혔거나 다시 연 다른 창이면 아무 일도 없다.
    fn close_another_ai(
        &mut self,
        token: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.another_ai_is(token) {
            self.cancel_overlay(window, cx);
        }
    }

    /// 시작 단추와 글 칸의 Ctrl+Enter: 고른 곳을 기억하고 보낸다. 아직 보낼 수 없으면 창을 그대로 둔다.
    ///
    /// 보내기를 시작하지 못하거나(새 터미널을 열지 못함) 실패하면 창이 남아 쓴 글이 사라지지 않는다.
    pub(crate) fn commit_another_ai(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 조합 중인 한글을 먼저 입력칸에 확정한다. 창을 닫은 뒤 그 글자가 터미널 입력 줄에 뒤늦게 들어가지 않고,
        // 확정은 조합 범위를 바꿔 쓰므로 아래에서 읽는 글에 한 번만 든다.
        crate::platform_keys::complete_composition(window);
        self.sync_another_ai_text(cx);
        let rows = self.another_ai_rows();
        let is_busy = self.another_ai_origin_is_busy();
        let ready = self.another_ai.as_ref().filter(|dialog| !dialog.is_sending).and_then(|dialog| {
            let marker = random_marker();
            dialog.model.start(&rows, is_busy, &marker).map(|start| {
                (
                    start,
                    dialog.terminal,
                    dialog.model.origin.folder.clone(),
                    dialog.opinion_input.clone(),
                    dialog.model.picks_to_save(&rows),
                )
            })
        });
        if let Some((start, origin, folder, token, picks)) = ready {
            cx.background_executor()
                .spawn(async move {
                    if AnotherAiStore::in_native_dir().save_share_picks(&picks).is_err() {
                        app_log::event("another ai: the last choices could not be saved");
                    }
                })
                .detach();
            self.start_another_ai(start, origin, folder, token, window, cx);
        }
    }

    /// 시작 결과대로 보낸다: 이어 열기는 계정을 바꾸고, 글은 대상 터미널 입력 줄에 놓을 때까지 들고 있는다.
    fn start_another_ai(
        &mut self,
        start: Start,
        origin: u32,
        folder: String,
        token: Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let outgoing = |target: Target, text: String, kind: HeldKind, link: Option<LinkSeed>| Outgoing {
            origin,
            folder: folder.clone(),
            token: token.clone(),
            target,
            text,
            kind,
            link,
        };
        match start {
            Start::Continue { target } => {
                self.close_another_ai(&token, window, cx);
                match target.profile_id() {
                    Some(id) => self.switch_terminal_account(origin, id, window, cx),
                    None => self.status = Some("This account cannot continue the conversation.".to_string()),
                }
            }
            Start::Handover { target, text } => {
                self.send_to_target(outgoing(target, text, HeldKind::Handover, None), window, cx)
            }
            Start::Opinion { target, text, link } => {
                self.send_to_target(outgoing(target, text, HeldKind::Question, Some(link)), window, cx)
            }
        }
    }

    /// 글을 보낼 터미널을 정해 글을 들고 있게 한다. 쉬는 터미널이 있으면 그 터미널을 보이고, 없으면 새 터미널을 열어 그 터미널에 놓는다.
    /// 의견이면 답을 돌려받을 연결도 대상 터미널에 건다.
    ///
    /// 창은 글을 맡긴 뒤에야 닫는다. 새 터미널을 열 수 없으면 이유를 상태 줄에 알리고 창을 그대로 둔다.
    fn send_to_target(
        &mut self,
        outgoing: Outgoing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Outgoing { origin, folder, token, target, text, kind, link } = outgoing;
        let from_title = self.workspace.name(origin).to_string();
        let origin_provider = terminal_state(self, origin).and_then(|state| state.program).unwrap_or_default();
        let target_provider = target.provider.clone();
        let place_link = move |this: &mut Self, id: u32| {
            if let Some(seed) = link {
                if this.links.get(id).is_some() {
                    // 그 터미널에 걸려 있던 앞선 질문은 새 질문으로 바뀐다.
                    this.status = Some("This terminal's earlier question no longer sends its answer back.".to_string());
                }
                this.links.link(id, Link::new(origin, origin_provider, target_provider, seed));
            }
        };
        if let Some(id) = self.resting_terminal_for(origin, &target) {
            self.held.hold(id, Held::new(text, kind, from_title, target.provider.clone(), false));
            place_link(self, id);
            self.close_another_ai(&token, window, cx);
            self.show_terminal(id, window, cx);
            cx.notify();
        } else if let Some(profile_id) = target.profile_id() {
            match self.account_terminal_request_at(profile_id, Some(folder)) {
                Ok(want) => {
                    let place = {
                        let work = self.workspace.work();
                        new_terminal_place(work.folder_of(origin), work.group_of(origin))
                    };
                    let provider = target.provider.clone();
                    let opened_token = token.clone();
                    let failed_token = token.clone();
                    let is_started = self.open_terminal_then(
                        want,
                        place,
                        None,
                        move |this, opened, window, cx| match opened {
                            Some(id) => {
                                this.held.hold(id, Held::new(text, kind, from_title, provider, true));
                                place_link(this, id);
                                this.close_another_ai(&opened_token, window, cx);
                                cx.notify();
                            }
                            // 열기에 실패했다. 창이 그대로 남아 있어 다시 보낼 수 있다.
                            None => {
                                if this.another_ai_is(&failed_token)
                                    && let Some(dialog) = &mut this.another_ai
                                {
                                    dialog.is_sending = false;
                                }
                                cx.notify();
                            }
                        },
                        window,
                        cx,
                    );
                    if is_started
                        && self.another_ai_is(&token)
                        && let Some(dialog) = &mut self.another_ai
                    {
                        dialog.is_sending = true;
                    }
                }
                Err(reason) => self.status = Some(reason),
            }
        } else {
            self.status = Some("Open a terminal for this account in the folder first.".to_string());
        }
    }
}
