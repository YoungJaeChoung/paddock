//! Source control 동작: 보기 바꾸기, 스테이징·커밋·되돌리기, 변경 비교 탭 열기·갱신, Git 상태가 창 사건에 맞춰 갱신되게 하는 연결.
use std::time::Instant;

use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::{AppContext, Context, Window};
use paddock_core::file_kind::FileKind;
use paddock_core::file_pane::FileTab;
use paddock_core::file_tree::child_path;
use paddock_core::git_branch::{BranchNameCheck, MENU_LIMIT, new_branch_check, normalize_branch_name};
use paddock_core::git_log::Commit;
use paddock_core::git_status::{Change, Section};
use paddock_core::work_model::is_inside;

use super::SidebarView;
use super::diff_view::{build_diff, parse_patch};
use super::model::{CommitState, Group, commit_hash_of, commit_state, commit_tab_path, paths_to_stage};
use crate::files::pane::FileContent;
use crate::git::gate::Trigger;
use crate::git::service::WriteKind;
use crate::git::state::Repo;
use crate::window_view::{Overlay, WorkWindow};
use crate::work::menu_model::MenuKind;
use gpui_kit::component::diff::DiffFile;

impl WorkWindow {
    /// 사이드바가 보여 줄 보기를 바꾼다. Source control 보기를 열면 저장소 상태를 한 번 새로 읽는다.
    pub(crate) fn show_sidebar_view(
        &mut self,
        view: SidebarView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scm.view != view {
            self.scm.view = view;
            // 빠른 설정은 보기 줄에서 열리므로 보기를 바꾸면 닫는다.
            self.close_quick_settings(window, cx);
            if view == SidebarView::SourceControl {
                self.ensure_commit_input(window, cx);
                self.git.note(Trigger::Entered, Instant::now());
                // 터미널에서 한 stash·가지 만들기는 HEAD를 바꾸지 않을 수 있어, 보기를 열 때 한 번 다시 읽는다.
                self.git.refresh_refs();
            }
            self.focus_selected(window, cx);
            cx.notify();
        }
    }

    /// 커밋 메시지 입력칸이 없으면 만든다. 입력칸 안의 Ctrl+Enter는 커밋이다. 입력칸의 줄 높이가 기존 화면보다 커서 한 줄에서 시작해
    /// 늘어나게 하고, 보이는 상자의 최소 높이(두 줄)는 보기가 정한다.
    fn ensure_commit_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scm.commit_input.is_none() {
            let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 6).placeholder("Message"));
            cx.subscribe_in(&input, window, |this, _input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { secondary: true, .. } => this.scm_commit(window, cx),
                InputEvent::Change => {
                    this.scm.note = None;
                    cx.notify();
                }
                _ => {}
            })
            .detach();
            self.scm.commit_input = Some(input);
        }
    }

    /// 커밋 입력칸에 든 글자. 입력칸이 없으면 빈 글자다.
    pub(crate) fn commit_message(
        &self,
        cx: &gpui_kit::App,
    ) -> String {
        self.scm.commit_input.as_ref().map(|input| input.read(cx).value().to_string()).unwrap_or_default()
    }

    /// 머리줄 새로 고침 단추: 바로 다시 읽는다.
    pub(crate) fn scm_refresh(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git.note(Trigger::Written, Instant::now());
        self.git.refresh_refs();
        cx.notify();
    }

    /// 탭 줄 가지 단추: 로컬 가지 목록 메뉴를 `position`에 연다. 지금 가지는 `current`로 표시되고, 맨 아래에 새 가지 만들기가 있다.
    pub(crate) fn open_branch_menu(
        &mut self,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.git.ready().is_some() {
            let names: Vec<String> = self.git.branches().iter().take(MENU_LIMIT).cloned().collect();
            let current = self.git.ready().and_then(|repo| repo.status.branch.clone());
            let position = self.tab_bar_menu_position(position);
            self.open_menu(MenuKind::Branches { names, current }, position, window, cx);
            // 다음에 열 때를 위해 목록을 새로 읽는다(터미널에서 만든 가지).
            self.git.refresh_refs();
        }
    }

    /// 가지 `name`으로 전환한다. 실패하면(덮일 변경이 있는 등) git이 알린 첫 줄이 상태 줄에 보인다.
    pub(crate) fn scm_checkout(
        &mut self,
        name: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let started = self.files_settled_for_git(cx).and_then(|()| self.git.checkout(name));
        self.note_start(started, cx);
    }

    /// 새 가지 이름을 받는 창을 연다.
    pub(crate) fn begin_new_branch(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.git.ready().is_some() {
            self.settle_composition(window, cx);
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Branch name"));
            cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } if this.scm.branch_input.as_ref() == Some(input) => {
                    this.scm_commit_new_branch(window, cx)
                }
                InputEvent::Change => cx.notify(),
                _ => {}
            })
            .detach();
            self.scm.branch_input = Some(input.clone());
            self.open_overlay(Overlay::NewBranch, window, cx);
            input.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    /// 새 가지 창의 이름 검사 결과. 입력은 공백을 `-`로 바꾼 뒤 검사한다.
    pub(crate) fn new_branch_name_check(
        &self,
        cx: &gpui_kit::App,
    ) -> BranchNameCheck {
        self.scm.branch_input.as_ref().map_or(BranchNameCheck::Empty, |input| {
            new_branch_check(&normalize_branch_name(&input.read(cx).value()), self.git.branches())
        })
    }

    /// 입력한 이름으로 가지를 만들고 전환한 뒤 창을 닫는다. 이름이 규칙에 맞지 않으면 아무것도 하지 않는다.
    pub(crate) fn scm_commit_new_branch(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let (Overlay::NewBranch, Some(input)) = (self.overlay.clone(), self.scm.branch_input.clone())
            && self.new_branch_name_check(cx) == BranchNameCheck::Valid
        {
            let typed = input.read(cx).value().to_string();
            // 입력 방식이 마지막 글자의 확정을 창이 닫힌 뒤 터미널에 뒤늦게 알려도 PTY로 가지 않게 기억한다.
            self.already_sent.note_commit_elsewhere(&typed);
            let started =
                self.files_settled_for_git(cx).and_then(|()| self.git.create_branch(&normalize_branch_name(&typed)));
            self.cancel_overlay(window, cx);
            self.note_start(started, cx);
        }
        cx.notify();
    }

    /// 작업 폴더를 바꾸는 git 쓰기(가지 전환·pull·stash) 앞 조건: 대기 중인 자동 저장을 모두 보내 두고, 저장이 진행 중이면 이유와 함께 거절한다.
    /// 확인→쓰기 사이에 git이 파일을 바꾸면 편집기의 저장이 그 변경을 덮을 수 있어서다. 거절되면 저장이 끝난 뒤 다시 누르면 된다.
    fn files_settled_for_git(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.flush_auto_save(cx);
        if self.saving.is_empty() { Ok(()) } else { Err("Saving open files first. Try again in a moment.".to_string()) }
    }

    /// 원격 일·전환·stash를 시작하지 못했을 때(다른 일이 진행 중 등) 이유를 상태 줄에 보인다.
    fn note_start(
        &mut self,
        started: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        if let Err(message) = started {
            self.status = Some(format!("Git: {message}"));
        }
        cx.notify();
    }

    pub(crate) fn scm_fetch(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let started = self.git.fetch();
        self.note_start(started, cx);
    }

    pub(crate) fn scm_pull(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let started = self.files_settled_for_git(cx).and_then(|()| self.git.pull());
        self.note_start(started, cx);
    }

    pub(crate) fn scm_push(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let started = self.git.push();
        self.note_start(started, cx);
    }

    /// 작업 폴더와 스테이징의 변경을 넣어 둔다. 넣어 둘 변경이 없으면 상태 줄에 알린다.
    pub(crate) fn scm_stash_push(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let n_tracked = self
            .git
            .ready()
            .map_or(0, |repo| repo.status.changes.iter().filter(|change| change.section != Section::Untracked).count());
        if n_tracked == 0 {
            self.status = Some("Git: There are no tracked changes to stash.".to_string());
        } else {
            let started = self.files_settled_for_git(cx).and_then(|()| self.git.stash_push());
            self.note_start(started, cx);
        }
        cx.notify();
    }

    /// 가장 최근에 넣어 둔 변경을 꺼낸다. 넣어 둔 것이 없으면 아무것도 하지 않는다.
    pub(crate) fn scm_stash_pop(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.git.n_stashes() > 0 {
            let started = self.files_settled_for_git(cx).and_then(|()| self.git.stash_pop());
            self.note_start(started, cx);
        }
        cx.notify();
    }

    /// 이력의 커밋을 누르면: 그 커밋의 변경 전체를 비교 보기 탭으로 연다.
    pub(crate) fn scm_open_commit(
        &mut self,
        commit: &Commit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(root) = self.git.ready().map(|repo| repo.root.clone()) {
            self.open_file_as(&commit_tab_path(&root, &commit.hash), FileKind::Commit, window, cx);
        }
    }

    /// 커밋 탭의 내용 읽기를 시작한다. 커밋 내용은 바뀌지 않으므로 이미 읽어 둔 것이 있으면 다시 읽지 않는다.
    pub(crate) fn start_commit_load(
        &mut self,
        path: String,
    ) {
        let key = paddock_core::file_pane::tab_key(&path, FileKind::Commit);
        if !self.file_views.contains_key(&key) {
            self.file_views.insert(key.clone(), FileContent::Loading);
            self.git.request_commit_diff(key, commit_hash_of(&path));
        }
    }

    pub(crate) fn scm_toggle_group(
        &mut self,
        group: Group,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.scm.collapsed.remove(&group) {
            self.scm.collapsed.insert(group);
        }
        cx.notify();
    }

    pub(crate) fn scm_stage(
        &mut self,
        path: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git.stage(path);
        cx.notify();
    }

    pub(crate) fn scm_unstage(
        &mut self,
        path: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git.unstage(path);
        cx.notify();
    }

    #[cfg(feature = "automation")]
    pub(crate) fn scm_stage_all(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git.stage_all();
        cx.notify();
    }

    /// 구획 머리의 `+`: 병합 구획은 충돌 행만, 변경 구획은 충돌을 건드리지 않고 스테이징한다.
    pub(crate) fn scm_stage_group(
        &mut self,
        group: Group,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = self.git.ready().and_then(|repo| paths_to_stage(&repo.status, group));
        self.git.stage_group(paths);
        cx.notify();
    }

    pub(crate) fn scm_unstage_all(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git.unstage_all();
        cx.notify();
    }

    /// 입력칸의 메시지로 스테이징된 변경을 커밋한다. 메시지가 비었으면 입력을 요구하는 한 줄만 보인다.
    pub(crate) fn scm_commit(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 커밋이 진행 중이면 다시 시작하지 않는다.
        if !self.git.is_committing() {
            let n_staged = self.git.ready().map_or(0, |repo| repo.status.n_in(Section::Staged));
            let message = self.commit_message(cx);
            match commit_state(n_staged, &message) {
                CommitState::Ready => {
                    self.scm.note = None;
                    self.git.commit(&message);
                }
                CommitState::NeedsMessage => self.scm.note = Some("Enter a commit message.".to_string()),
                CommitState::NothingStaged => {}
            }
        }
        cx.notify();
    }

    /// 변경 행을 누르면: 추적 중인 변경은 비교 탭을, 추적하지 않는 새 파일은 읽기 전용 파일 탭을 연다.
    pub(crate) fn scm_open_row(
        &mut self,
        change: &Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(root) = self.git.ready().map(|repo| repo.root.clone()) {
            let path = child_path(&root, &change.path);
            match change.section {
                Section::Untracked => self.open_file(&path, window, cx),
                Section::Staged => self.open_file_as(&path, FileKind::Diff { staged: true }, window, cx),
                Section::Merge | Section::Changes => {
                    self.open_file_as(&path, FileKind::Diff { staged: false }, window, cx)
                }
            }
        }
    }

    /// 변경 되돌리기 확인 창을 연다.
    pub(crate) fn scm_ask_discard(
        &mut self,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_overlay(Overlay::Discard(change), window, cx);
    }

    /// 확인 창에서 승인한 되돌리기를 실행한다.
    pub(crate) fn scm_confirm_discard(
        &mut self,
        change: &Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git.discard(change);
        self.cancel_overlay(window, cx);
    }

    /// 변경 비교 읽기를 시작한다. 읽는 동안 이미 보이던 내용이 있으면 그대로 두고, 없으면 빈 자리를 보인다.
    pub(crate) fn start_diff_load(
        &mut self,
        path: String,
        staged: bool,
    ) {
        let kind = FileKind::Diff { staged };
        let key = paddock_core::file_pane::tab_key(&path, kind);
        match self.git.change_for(&path, staged) {
            Some(change) => {
                self.file_views.entry(key.clone()).or_insert(FileContent::Loading);
                self.git.request_diff(key, change);
            }
            None => {
                self.file_views.insert(key, FileContent::Failed("This file has no changes.".to_string()));
            }
        }
    }

    fn finish_diff_load(
        &mut self,
        key: String,
        result: Result<Vec<DiffFile>, String>,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.open_file_keys().any(|open| open == key) {
            let content = match result {
                Ok(files) => FileContent::Diff(build_diff(files, cx)),
                Err(message) => FileContent::Failed(message),
            };
            self.file_views.insert(key, content);
        }
    }

    /// 저장소가 바뀌었을 때 열려 있는 비교 탭을 맞춘다: 변경이 사라진 탭은 닫고, 남은 탭은 다시 읽는다.
    /// 지금 읽은 저장소 밖 파일의 비교 탭은 건드리지 않는다.
    fn refresh_diff_tabs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(root) = self.git.ready().map(|repo| repo.root.clone()) {
            self.refresh_diff_tabs_of(&root, window, cx);
        }
    }

    fn refresh_diff_tabs_of(
        &mut self,
        root: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self.workspace.view_key();
        let mut gone: Vec<(paddock_core::work_model::GroupKey, usize)> = Vec::new();
        let mut reload: Vec<(String, bool, bool)> = Vec::new();
        for (key, pane) in self.workspace.files().iter() {
            for (index, tab) in pane.tabs.iter().enumerate().rev() {
                if let FileKind::Diff { staged } = tab.kind
                    && is_inside(root, &tab.path)
                {
                    if self.git.change_for(&tab.path, staged).is_none() {
                        gone.push((key.clone(), index));
                    } else {
                        let visible = shown.as_ref() == Some(key) && pane.selected == index;
                        reload.push((tab.path.clone(), staged, visible));
                    }
                }
            }
        }
        for (path, staged, visible) in reload {
            if visible {
                self.start_diff_load(path, staged);
            } else {
                self.file_views.remove(&paddock_core::file_pane::tab_key(&path, FileKind::Diff { staged }));
            }
        }
        for (key, index) in gone {
            if shown.as_ref() == Some(&key) {
                self.close_file_tab(index, window, cx);
            } else {
                self.workspace.close_file(&key, index);
            }
        }
        self.prune_file_views();
    }

    /// 창 사건을 Git 실행 시점 사건으로 옮긴다: 이 폴더 안 터미널의 출력, 창이 활성으로 돌아옴.
    fn sync_git_gates(
        &mut self,
        window: &Window,
    ) {
        let now = Instant::now();
        let latest: Vec<(String, u32, Option<Instant>)> = self
            .workspace
            .tabs()
            .iter()
            .map(|tab| {
                (
                    tab.daemon.clone(),
                    tab.id,
                    tab.content.session.grid.shared.last_output_at.lock().ok().and_then(|at| *at),
                )
            })
            .collect();
        let changed = self.scm.output.observe(latest.iter().map(|(daemon, id, at)| (daemon.as_str(), *id, *at)));
        let output_seen = changed.into_iter().any(|id| {
            self.workspace
                .tab(id)
                .and_then(|tab| tab.content.session.grid.shared.state.lock().ok().and_then(|state| state.clone()))
                .and_then(|state| state.cwd)
                .is_some_and(|cwd| self.git.covers(&cwd))
        });
        if output_seen {
            self.git.note(Trigger::Output, now);
        }
        let active = window.is_window_active();
        if active && !self.scm.was_active {
            self.git.note(Trigger::Entered, now);
        }
        self.scm.was_active = active;
    }

    /// 200 ms 갱신마다 부른다: 사건 전달, 결과 반영, 쓰기 결과 처리, 열린 비교 탭 맞춤. 화면에 보이는 것이 바뀌었으면 true다.
    pub(crate) fn pump_git(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.sync_git_gates(window);
        let mut changed = self.git.tick(Instant::now());
        while let Some(done) = self.git.take_written() {
            changed = true;
            match (done.kind, done.result) {
                (WriteKind::Commit, Ok(())) => {
                    self.scm.note = None;
                    if let Some(input) = self.scm.commit_input.clone() {
                        input.update(cx, |state, cx| state.set_value("", window, cx));
                    }
                }
                (WriteKind::Commit, Err(message)) => self.scm.note = Some(message),
                // 자동 fetch의 실패는 알리지 않고(네트워크가 끊긴 동안 3분마다 뜨지 않게) 기록만 한다.
                (WriteKind::AutoFetch, Err(_)) => crate::app_log::event("git: automatic fetch failed"),
                // 충돌로 멈춘 stash pop은 stash를 지우지 않는다: 충돌을 풀고 나서 직접 지워야 함을 함께 알린다.
                (WriteKind::StashPop, Err(message)) if message.starts_with("Conflicts") => {
                    self.status = Some(format!("Git: {message} \u{2014} the stash was kept."))
                }
                (_, Ok(())) => {}
                (_, Err(message)) => self.status = Some(format!("Git: {message}")),
            }
        }
        while let Some((key, result)) = self.git.take_diff() {
            changed = true;
            // 큰 비교는 읽는 데 시간이 걸리므로 작업 스레드에서 읽고 보기만 창 스레드에서 만든다.
            cx.spawn_in(window, async move |this, cx| {
                let parsed =
                    cx.background_executor().spawn(async move { result.and_then(|patch| parse_patch(&patch)) }).await;
                let _ = this.update_in(cx, |this, _window, cx| {
                    this.finish_diff_load(key, parsed, cx);
                    cx.notify();
                });
            })
            .detach();
        }
        if self.git.generation() != self.scm.seen_generation && matches!(self.git.repo(), Repo::Ready(_)) {
            self.scm.seen_generation = self.git.generation();
            self.refresh_diff_tabs(window, cx);
            changed = true;
        }
        changed
    }
}

/// 탭 하나가 비교 탭(변경 비교·커밋)인지.
pub fn is_diff_tab(tab: &FileTab) -> bool {
    matches!(tab.kind, FileKind::Diff { .. } | FileKind::Commit)
}
