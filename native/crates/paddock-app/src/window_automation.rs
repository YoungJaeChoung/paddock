//! 자동 점검 대본의 창 연결: 상태 수집(`automation_tick`)과 대본 명령 실행(`automation_action`).
//!
//! `gui`와 `automation` 기능이 함께 켜진 개발·점검 빌드에서만 컴파일된다.
use std::time::{Duration, Instant};

use gpui_kit::{AppContext, Context, Window};
use paddock_core::git_status::Change;
use paddock_core::layout_model::Orientation;
use paddock_core::markdown_view::View;
use paddock_core::usage_scopes::{BarMode, bar_groups, search_visible};
use paddock_core::work_model::{GroupKey, folder_name};
use serde_json::Value;

use crate::files::open::NoticeAction;
use crate::files::pane::FileContent;
use crate::git::state::Repo;
use crate::look::colors;
use crate::overlay::Overlay;
use crate::quick_settings::model::{Field, Row};
use crate::quit_policy::OnQuit;
use crate::scm::SidebarView;
use crate::settings::{Settings, key};
use crate::tabs::overflow_look;
use crate::window_view::{Notice, Phase, WorkWindow};
use crate::work::menu_model::MenuKind;
use crate::work::terminal_row::RowTarget;

/// 자동 점검이 상태 글 재료를 다시 조립하는 간격. 대본 동작·키·창 크기 변경을 처리한 틱은 간격과 무관하게 바로 조립한다.
/// 매 틱(16 ms)마다 조립하면 점검 빌드의 CPU가 사용자 빌드보다 훨씬 높게 잰다.
const PROBE_INTERVAL: Duration = Duration::from_millis(50);

impl WorkWindow {
    /// 자동 점검 대본을 창에 연결한다. 갱신 루프가 대본이 부탁한 일(키·크기·닫기)을 처리하고 창 상태를 대본에 보인다.
    pub fn start_automation(
        &mut self,
        hooks: crate::automation::Hooks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hooks = Some(hooks.clone());
        crate::automation::watch_ui_thread();
        crate::platform_keys::note_window_handle("main", window);
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                let keys: Vec<String> = hooks.pending_keys.lock().unwrap().iter().cloned().collect();
                // 키는 창 보기를 빌려 쓰지 않는 갱신으로 넣는다 — 키 처리기가 창 보기를 다시 빌리기 때문이다.
                let _ = cx.update(|window, cx| {
                    for key in &keys {
                        if let Ok(keystroke) = gpui_kit::Keystroke::parse(key) {
                            window.dispatch_keystroke(keystroke, cx);
                        }
                    }
                });
                // 분리 창에 넣을 키도 같은 이유로 창 보기를 빌리지 않는 갱신으로 그 창에 넣는다.
                let window_keys: Vec<String> = hooks.window_keys.lock().unwrap().iter().cloned().collect();
                for entry in &window_keys {
                    let target = entry.split_once(' ').and_then(|(id, key)| {
                        let handle = this.read_with(cx, |this, _| this.detached_window_handle_named(id)).ok().flatten();
                        handle.zip(gpui_kit::Keystroke::parse(key).ok())
                    });
                    if let Some((handle, keystroke)) = target {
                        // 본 창을 빌리지 않는 앱 수준 갱신으로 넣는다 — 분리 창의 키 처리기가 본 창을 다시 빌리기 때문이다.
                        let _ = cx.update_window(handle, |_, detached_window, app| {
                            detached_window.dispatch_keystroke(keystroke, app)
                        });
                    }
                }
                hooks.window_keys.lock().unwrap().drain(..window_keys.len());
                let updated =
                    this.update_in(cx, |this, window, cx| this.automation_tick(&hooks, !keys.is_empty(), window, cx));
                hooks.pending_keys.lock().unwrap().drain(..keys.len());
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn automation_tick(
        &mut self,
        hooks: &crate::automation::Hooks,
        keys_sent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use std::sync::atomic::Ordering;

        use crate::automation::{Probe, ProbeTab};

        let now = Instant::now();
        crate::automation::mark_ui_tick();
        let cpu = crate::automation::thread_cpu_time();
        if let Some(last) = self.tick_gap.0 {
            let gap = now - last;
            let busy = cpu.saturating_sub(self.tick_cpu.0);
            if gap > self.tick_gap.1 {
                self.tick_gap.1 = gap;
                self.tick_cpu.1 = busy;
            }
            self.tick_cpu.2 = self.tick_cpu.2.max(busy);
        }
        self.tick_gap.0 = Some(now);
        self.tick_cpu.0 = cpu;
        let actions: Vec<String> = hooks.pending_actions.lock().unwrap().iter().cloned().collect();
        for action in &actions {
            self.automation_action(action, window, cx);
        }
        hooks.pending_actions.lock().unwrap().drain(..actions.len());
        let mut forced = keys_sent || !actions.is_empty();
        if let Some((width, height)) = hooks.pending_resize.lock().unwrap().take() {
            window.resize(gpui_kit::size(gpui_kit::px(width), gpui_kit::px(height)));
            cx.notify();
            forced = true;
        }
        let due = self.probe_at.is_none_or(|at| now.duration_since(at) >= PROBE_INTERVAL);
        if forced || due {
            self.probe_at = Some(now);
            // 경로 링크 목록은 요약을 조립할 때만 새로 채운다(갱신 루프마다 화면을 훑지 않는다).
            self.refresh_term_links(cx);
            let detailed = hooks.state_readers.load(Ordering::Relaxed) > 0;
            let mut probe = hooks.probe.lock().unwrap();
            *probe = Probe {
                tabs: self
                    .workspace
                    .tabs()
                    .iter()
                    .map(|tab| ProbeTab {
                        id: tab.id,
                        name: self.workspace.name(tab.id).to_string(),
                        shell_pid: tab.content.session.shell_pid,
                        grid: tab.content.session.grid.clone(),
                        state: tab.content.session.grid.shared.state.lock().unwrap().clone(),
                        unseen: self.done.is_unseen(tab.id),
                        folder: self.workspace.work().folder_of(tab.id).map(str::to_string),
                        group: self.workspace.work().group_of(tab.id),
                        place: if self.workspace.is_detached(tab.id) { "detached" } else { "main" },
                        held: self
                            .held
                            .get(tab.id)
                            .map(|held| format!("{}:{}", held.kind.noun(), held.text.chars().count())),
                        link: self.links.get(tab.id).map(|link| {
                            if link.is_unreadable {
                                "unreadable".to_string()
                            } else {
                                format!("ready:{}", link.n_turns_ready)
                            }
                        }),
                    })
                    .collect(),
                selected: self.workspace.selected(),
                overlay: self.overlay.name(),
                sound_requests: crate::automation::sound_requests(),
                view: self.workspace.view_ids(),
                menu: match self.menu.as_ref().map(|menu| &menu.kind) {
                    None => "none",
                    Some(MenuKind::Terminal(_)) => "terminal",
                    Some(MenuKind::Group(_)) => "group",
                    Some(MenuKind::Folder(_)) => "folder",
                    Some(MenuKind::Environments) => "environments",
                    Some(MenuKind::NewTerminal(_)) => "new-terminal",
                    Some(MenuKind::AccountSwitch(_)) => "account-switch",
                    Some(MenuKind::Entry { .. }) => "entry",
                    Some(MenuKind::Editor { .. }) => "editor",
                    Some(MenuKind::PickAgent(_)) => "pick-agent",
                    Some(MenuKind::FileTab(_)) => "file-tab",
                    Some(MenuKind::Branches { .. }) => "branches",
                },
                rows: self.sidebar_rows(),
                accounts: self.accounts_rows(),
                layout: self
                    .workspace
                    .view_layout()
                    .map(|layout| paddock_core::layout_model::Layout::serialize(Some(&layout)).to_string())
                    .unwrap_or_default(),
                sidebar_collapsed: self.workspace.sidebar_collapsed(),
                look: self.look_summary(),
                daemon: self.daemon_summary().0,
                notice: self.daemon_summary().1,
                files: self.files_summary(detailed, cx),
                sync: self.sync_summary(cx),
                usage: self.usage_summary(window, cx),
                detailed,
                windows: self
                    .detached_windows
                    .iter()
                    .map(|(id, detached)| crate::automation::ProbeWindow {
                        id: *id,
                        title: detached.shared.title.borrow().clone(),
                        size: detached.shared.size.get(),
                        active: detached.shared.active.get(),
                        n_activation_requests: detached.shared.n_activation_requests.get(),
                        unseen: self.done.is_unseen(*id),
                    })
                    .collect(),
                main_active: window.is_window_active(),
                n_main_activation_requests: self.n_main_activation_requests,
                body: self.body_size.get(),
                overflow: self
                    .tab_scrolls
                    .borrow()
                    .iter()
                    .map(|(key, handle)| {
                        let look = overflow_look(handle);
                        (*key, look.hidden_left, look.hidden_right)
                    })
                    .collect(),
            };
            crate::automation::publish_state(&probe);
        }
        if hooks.close_window.swap(false, Ordering::Relaxed) && self.on_close_requested(window, cx) {
            window.remove_window();
        }
    }

    /// 상태 줄 사용량 요약(대본이 읽는다): `usage mode= button= items= reading= <도구>=<이름>:<창>=<사용량>…`와 게이지마다 말풍선 `usage-tip`.
    /// 값이 없으면 그 이유 글이 괄호로 들어간다. 계정 폴더 경로나 로그인 값은 싣지 않는다.
    fn usage_summary(
        &self,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> Vec<String> {
        use paddock_core::usage_scopes::{ValueView, compact_button_visible, group_summary};
        let items = self.usage.items;
        let groups = bar_groups(&self.usage.book, &|provider| items.provider(provider), chrono::Utc::now().timestamp());
        let mode = self.usage_mode.get();
        let on = |value: bool| if value { "on" } else { "off" };
        let mut lines = vec![format!(
            "usage mode={} button={} items=claude:{},codex:{},memory:{},agy:{} reading={} {}",
            if mode == BarMode::Compact { "compact" } else { "full" },
            if compact_button_visible(mode, &groups, items.any_usage()) { "yes" } else { "no" },
            on(items.claude),
            on(items.codex),
            on(items.memory),
            on(items.agy),
            if self.usage.is_reading() { "yes" } else { "no" },
            if groups.is_empty() {
                "groups=none".to_string()
            } else {
                groups.iter().map(group_summary).collect::<Vec<_>>().join(" ")
            }
        )];
        lines.push(format!(
            "memory percent={} source={} warned={} notice={} target={}",
            self.memory
                .gauge
                .as_ref()
                .and_then(|gauge| gauge.percent)
                .map_or("-".to_string(), |percent| percent.to_string()),
            match self.memory.gauge.as_ref().map(|gauge| gauge.source) {
                Some(paddock_core::memory_guard::Source::Wsl) => "wsl",
                Some(paddock_core::memory_guard::Source::System) => "system",
                None => "-",
            },
            if self.memory.warned() { "yes" } else { "no" },
            self.memory.notice.as_ref().map_or("-", |notice| notice.message.as_str()),
            self.memory
                .notice
                .as_ref()
                .and_then(|notice| notice.target.as_ref())
                .map_or("-", |(_, label)| label.as_str()),
        ));
        if let Some(details) = self.memory.gauge.as_ref().and_then(|gauge| gauge.details.as_ref()) {
            lines.push(format!("memory-tip {}", details.summary));
        }
        lines.extend(crate::usage::setup::summary_lines(self.wsl_launcher_state.as_deref()));
        let selected = self.workspace.selected();
        let conversation = selected
            .and_then(|id| self.workspace.tab(id))
            .and_then(|tab| tab.content.session.grid.shared.state.lock().ok().and_then(|state| state.clone()))
            .and_then(|state| state.conversation);
        let start_mark = if conversation.as_ref().is_some_and(|conversation| conversation.start_mark.is_some()) {
            "yes"
        } else {
            "no"
        };
        let conversation = conversation.map_or("-".to_string(), |conversation| conversation.session_id);
        lines.push(format!(
            "account-switch switching={} conversation={conversation} start-mark={start_mark}",
            if selected.is_some_and(|id| self.switching.contains(&id)) { "yes" } else { "no" }
        ));
        lines.extend(self.account_menu_summary());
        let loaded = Settings::load();
        let settings = loaded.values();
        lines.push(format!(
            "usage-setup-settings memory-notice={} limit={} wsl-launcher={} focus={} notice={}",
            on(settings.memory_notice()),
            settings.memory_notice_minimum_mb(),
            settings.wsl_claude_launcher().as_str(),
            if self.overlay_focus.is_focused(window) { "overlay" } else { "other" },
            self.status.as_deref().unwrap_or("-")
        ));
        for group in &groups {
            match &group.value {
                ValueView::Meters { meters, .. } => {
                    lines.extend(
                        meters
                            .iter()
                            .map(|meter| format!("usage-tip {} {}: {}", group.provider, meter.label, meter.title)),
                    );
                }
                ValueView::State { text, title } => {
                    lines.push(format!("usage-tip {} ({text}): {title}", group.provider))
                }
            }
        }
        if let Some(popup) = self.usage_popup.as_ref() {
            let sections = self.usage_popup_sections(cx);
            let query = self.usage_popup_query(cx);
            let rows: Vec<&paddock_core::usage_scopes::PopupRow> =
                sections.iter().flat_map(|section| section.rows.iter()).collect();
            let state_of = |row: &paddock_core::usage_scopes::PopupRow| match &row.value {
                ValueView::Meters { .. } => "ready",
                ValueView::State { text, .. } => match *text {
                    "Loading\u{2026}" => "loading",
                    "Unavailable" => "unavailable",
                    "Hidden in Quick settings" => "hidden",
                    _ => "empty",
                },
            };
            lines.push(format!(
                "usage-popup open=yes search={} search-shown={} retry={} opening={} error={} rows={}",
                if query.is_empty() { "-" } else { query.as_str() },
                if search_visible(self.usage.book.profiles().len(), &query) { "yes" } else { "no" },
                if self.usage.book.retry_visible(&|provider| items.provider(provider)) { "yes" } else { "no" },
                popup.opening.as_deref().unwrap_or("-"),
                if popup.error.is_empty() { "-" } else { popup.error.as_str() },
                if rows.is_empty() {
                    "-".to_string()
                } else {
                    rows.iter()
                        .map(|row| format!("{}:{}:{}", row.scope.provider, row.name.replace(' ', "_"), state_of(row)))
                        .collect::<Vec<_>>()
                        .join(" ")
                }
            ));
            for (index, row) in rows.iter().enumerate() {
                let values = match &row.value {
                    ValueView::Meters { meters, .. } => meters
                        .iter()
                        .map(|meter| format!("{}={}", meter.label, meter.used))
                        .collect::<Vec<_>>()
                        .join(","),
                    ValueView::State { text, .. } => format!("({text})"),
                };
                lines.push(format!(
                    "usage-row {} {} name={} in-bar={} default={} env={} open={} values={}",
                    index + 1,
                    row.scope.provider,
                    row.name.replace(' ', "_"),
                    if row.in_bar { "yes" } else { "no" },
                    if row.is_default_cli { "yes" } else { "no" },
                    row.environment.replace(' ', "_"),
                    if row.can_open { "yes" } else { "no" },
                    values
                ));
            }
        } else {
            lines.push("usage-popup open=no".to_string());
        }
        lines
    }

    /// 데몬 연결 상태와 터미널 없이 보이는 안내 이름(대본이 읽는다). 연결 중이거나 연결하지 못했으면 데몬은 `-`다.
    fn daemon_summary(&self) -> (&'static str, &'static str) {
        match &self.phase {
            Phase::Ready => (if self.daemon_outdated { "outdated" } else { "same" }, "none"),
            Phase::Connecting(_) => ("-", "none"),
            Phase::Notice(Notice::ProtocolMismatch { daemon_version: Some(_) }) => ("-", "protocol-mismatch"),
            Phase::Notice(Notice::ProtocolMismatch { daemon_version: None }) => ("-", "protocol-mismatch-v1"),
            Phase::Notice(Notice::DaemonStalled) => ("-", "stalled"),
            Phase::Notice(Notice::Failed(_)) => ("-", "failed"),
        }
    }

    /// 지금 적용된 화면 모양과 빠른 설정 패널 상태(대본이 읽는다). 배경색은 지금 색 묶음의 본문 바탕이다.
    fn look_summary(&self) -> String {
        format!(
            "theme={} zoom={} font={}px terminal_family={} interface_family={} app_bg=#{:06x} quick={} expanded={}",
            crate::look::mode().theme_name(),
            crate::look::zoom(),
            crate::look::terminal_font_size(),
            crate::look::terminal_family().replace(' ', "_"),
            crate::look::interface_family().replace(' ', "_"),
            colors().app_bg,
            if self.quick.open { "open" } else { "closed" },
            self.quick.expanded.map_or("-".to_string(), |field| format!("{field:?}"))
        )
    }

    /// 사이드바 행 요약(대본이 읽는다): 사이드바가 그리는 것과 같은 행 목록에서 만든다.
    fn sidebar_rows(&self) -> Vec<String> {
        use paddock_core::work_model::Row;

        let work = self.workspace.work();
        let mut rows = Vec::new();
        if work.folders.is_empty() {
            rows.push("empty-guide".to_string());
        }
        for row in work.visible_rows(self.workspace.selected(), &self.show_all) {
            rows.push(match row {
                Row::Repo { key, name, expanded, n_folders, current } => {
                    let tip = crate::work::list_view::repo_tip(self, &key).replace(' ', "_");
                    format!("repo key={key} name={name} expanded={expanded} n={n_folders} current={current} tip={tip}")
                }
                Row::Folder { key, expanded, n_terminals, current, in_repo } => {
                    let name = folder_name(&key, work.folder_label(&key), None);
                    let tip = crate::work::list_view::folder_tip(self, &key).replace(' ', "_");
                    format!(
                        "folder key={key} name={name} expanded={expanded} n={n_terminals} current={current} in_repo={in_repo} tip={tip}"
                    )
                }
                Row::Terminal(terminal) => {
                    format!(
                        "terminal id={} name={}{}{} status={}",
                        terminal.id,
                        terminal.name,
                        terminal.suffix,
                        if self.workspace.is_detached(terminal.id) { " meta=other_window" } else { "" },
                        self.status_label(terminal.id)
                    )
                }
                Row::More { folder, n_hidden } => format!("more folder={folder} n={n_hidden}"),
            });
        }
        for group in &work.groups {
            let name = work.name_of(group.root).unwrap_or("");
            let tip = crate::work::list_view::group_tip(self, group).replace(' ', "_");
            rows.push(format!(
                "group root={} name={name} n={} last_used={}{} status={} tip={tip}",
                group.root,
                group.members.len(),
                group.last_used,
                if self.workspace.is_detached(group.last_used) { " meta=other_window" } else { "" },
                self.status_label(group.root)
            ));
        }
        rows
    }

    /// 행에 보이는 에이전트 상태 글자(띄어쓰기는 `_`). 그리지 않으면 `-`다(대본이 읽는다).
    fn status_label(
        &self,
        id: u32,
    ) -> String {
        let state = crate::work::list_view::terminal_state(self, id);
        crate::agent_view::status_of(state.as_ref()).map_or("-".to_string(), |status| status.label.replace(' ', "_"))
    }

    /// 파일 목록 요약(대본이 읽는다): 목록이 그리는 것과 같은 행에서 만든다.
    fn files_summary(
        &self,
        detailed: bool,
        cx: &gpui_kit::App,
    ) -> Vec<String> {
        let watch = match (self.files.is_loaded(), self.files.is_polled()) {
            (false, _) => "-",
            (true, true) => "polling",
            (true, false) => "events",
        };
        let mut lines = vec![
            format!("files-folder={}", self.files.folder().unwrap_or("-")),
            format!("files-expanded={}", self.files.files_expanded),
            format!("files-loaded={}", self.files.is_loaded()),
            format!("files-watch={watch}"),
            format!("files-read-ms={}", self.files.last_read_ms()),
            format!("files-reads={}", self.files.n_listings()),
            format!("files-read-off-window={}", self.files.read_off_window()),
        ];
        let shown_rows = if self.files.files_expanded { self.files.rows() } else { &[] };
        for row in shown_rows {
            lines.push(match row.notice {
                Some(notice) => format!("file-notice {} {notice}", row.depth),
                None => format!(
                    "file-row {} {} {}{}{}",
                    row.depth,
                    if row.is_dir { "dir" } else { "file" },
                    row.name,
                    if row.expanded { " expanded" } else { "" },
                    self.mark_summary(&row.path, row.is_dir)
                ),
            });
        }
        lines.extend(self.file_tab_lines(detailed, cx));
        lines.extend(self.search_lines());
        lines.extend(self.terminal_link_lines());
        lines.extend(self.scm_lines());
        lines.push(format!("ui-max-gap-ms={}", self.tick_gap.1.as_millis()));
        lines.push(format!("ui-max-gap-cpu-ms={}", self.tick_cpu.1.as_millis()));
        lines.push(format!("ui-max-busy-ms={}", self.tick_cpu.2.as_millis()));
        lines
    }

    /// 폴더 검색 요약(대본이 읽는다): `search open=y|n scope= query= n_results= n_files= capped=y|n state=idle|running|done|error runs= searched= options=`,
    /// 오류가 있으면 `search-error <글>`, 일치 줄마다 `search-row <검색 폴더 기준 파일 경로> <줄>`(앞의 100개).
    fn search_lines(&self) -> Vec<String> {
        const ROWS_SHOWN: usize = 100;
        let state = &self.search;
        let results = state.results();
        let yes_no = |on: bool| if on { "y" } else { "n" };
        let status = match (state.failure().is_some(), state.is_running(), state.is_finished()) {
            (true, _, _) => "error",
            (_, true, _) => "running",
            (_, _, true) => "done",
            _ => "idle",
        };
        let options: Vec<&str> = [
            (state.options.case_sensitive, "case"),
            (state.options.whole_word, "word"),
            (state.options.regex, "regex"),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, name)| name)
        .collect();
        let mut lines = vec![format!(
            "search open={} scope={} query={} n_results={} n_files={} capped={} state={status} runs={} searched={} options={}",
            yes_no(state.open),
            state.scope().unwrap_or("-"),
            state.query(),
            results.n_matches(),
            results.files().len(),
            yes_no(results.capped()),
            state.n_started(),
            state.n_files_searched(),
            if options.is_empty() { "-".to_string() } else { options.join(",") }
        )];
        lines.extend(state.failure().map(|message| format!("search-error {message}")));
        if state.open && state.scope().is_none() {
            lines.push(format!("search-notice {}", paddock_core::search_model::NO_FOLDER_NOTICE));
        }
        for file in results.files() {
            for found in &file.matches {
                if lines.len() <= ROWS_SHOWN {
                    lines.push(format!("search-row {} {}", file.relative, found.line));
                }
            }
        }
        lines
    }

    /// 선택한 터미널 화면의 경로 링크 목록을 터미널 보기의 확인 기억에서 새로 채운다(파일 시스템은 읽지 않는다).
    fn refresh_term_links(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        let selected =
            self.workspace.selected().and_then(|id| self.workspace.tab(id).map(|tab| (id, tab.content.view.clone())));
        self.term_links = match selected {
            Some((id, view)) => {
                view.update(cx, |view, cx| view.checked_targets(cx)).into_iter().map(|target| (id, target)).collect()
            }
            None => Vec::new(),
        };
    }

    /// 선택한 터미널 화면에서 실제 파일을 가리키는 경로 링크 요약(대본이 읽는다): `term-link <터미널 번호> <경로> <줄|->`, 화면 위에서 아래 순서.
    fn terminal_link_lines(&self) -> Vec<String> {
        self.term_links
            .iter()
            .map(|(id, target)| {
                format!(
                    "term-link {id} {} {}",
                    target.path,
                    target.line.map_or("-".to_string(), |line| line.to_string())
                )
            })
            .collect()
    }

    /// 파일 행의 Git 표시 요약: ` mark=M color=modified`(파일) 또는 ` mark=- color=modified`(폴더). 표시가 없으면 빈 글자다.
    fn mark_summary(
        &self,
        path: &str,
        is_dir: bool,
    ) -> String {
        let color_name = |color: paddock_core::file_marks::MarkColor| format!("{color:?}").to_lowercase();
        if is_dir {
            self.git.marks().folder(path).map_or(String::new(), |color| format!(" mark=- color={}", color_name(color)))
        } else {
            self.git
                .marks()
                .file(path)
                .map_or(String::new(), |mark| format!(" mark={} color={}", mark.letter.glyph(), color_name(mark.color)))
        }
    }

    /// Source control 요약(대본이 읽는다): 사이드바 보기, 저장소 읽기 상태·개수, 변경 행, 입력칸 아래 한 줄, git 실행 횟수.
    ///
    /// `view=work|scm`, `scm state=ready|reading|none|unavailable repo= branch= merge= staged= changes= untracked= runs= generation=`,
    /// `scm-row <구획> <글자> <경로>`, `scm-note <글>`, `git-calls local= wsl=`(앱이 띄운 git·`wsl.exe` 프로세스 수).
    fn scm_lines(&self) -> Vec<String> {
        use paddock_core::git_status::{Section, mark_of};

        let mut lines = vec![format!("view={}", self.scm.view.name())];
        let (state, repo, branch, counts) = match self.git.repo() {
            Repo::Ready(repo) => (
                "ready",
                repo.root.clone(),
                repo.status.head_label().unwrap_or_else(|| "-".to_string()),
                [Section::Merge, Section::Staged, Section::Changes, Section::Untracked].map(|s| repo.status.n_in(s)),
            ),
            Repo::Reading => ("reading", "-".to_string(), "-".to_string(), [0; 4]),
            Repo::NoRepository => ("none", "-".to_string(), "-".to_string(), [0; 4]),
            Repo::Unavailable(_) => ("unavailable", "-".to_string(), "-".to_string(), [0; 4]),
        };
        lines.push(format!(
            "scm state={state} repo={repo} branch={branch} merge={} staged={} changes={} untracked={} runs={} generation={} badge={}",
            counts[0],
            counts[1],
            counts[2],
            counts[3],
            self.git.n_status_runs(),
            self.git.generation(),
            crate::scm::model::badge_text(self.git.n_changes()).unwrap_or_else(|| "-".to_string())
        ));
        if let Overlay::Discard(change) = &self.overlay {
            let prompt = crate::scm::model::discard_prompt(change);
            lines.push(format!("discard-prompt {} | {} | {}", prompt.headline, prompt.detail, prompt.confirm));
        }
        if let Some(repo) = self.git.ready() {
            for group in crate::scm::model::GROUPS {
                for change in crate::scm::model::rows_of(&repo.status, group) {
                    lines.push(format!("scm-row {} {} {}", group.name(), mark_of(change).glyph(), change.path));
                }
            }
        }
        if let Some(note) = &self.scm.note {
            lines.push(format!("scm-note {note}"));
        }
        let (local, wsl) = crate::git::runner::n_runs();
        lines.push(format!("git-calls local={local} wsl={wsl}"));
        lines
    }

    /// 파일 탭 요약(대본이 읽는다): 지금 보는 묶음의 칸 상태, 모든 묶음의 파일 탭, 선택한 탭의 내용 요약.
    ///
    /// `file-pane ratio= tabs= active=`, `file-tab <묶음> <종류> <경로> [selected] [shown]`,
    /// `file-view kind= state= … external-button=yes|no`. 묶음은 `folder:<key>` 또는 `group:<시작 터미널>`이다.
    fn file_tab_lines(
        &self,
        detailed: bool,
        cx: &gpui_kit::App,
    ) -> Vec<String> {
        let label = |key: &GroupKey| match key {
            GroupKey::Folder(folder) => format!("folder:{folder}"),
            GroupKey::Group(root) => format!("group:{root}"),
        };
        let shown = self.workspace.view_key();
        let mut lines = Vec::new();
        if let Some(pane) = self.workspace.file_pane() {
            lines.push(format!(
                "file-pane ratio={:.2} tabs={} active={}",
                pane.ratio,
                pane.tabs.len(),
                if self.file_active() { "yes" } else { "no" }
            ));
        }
        for (key, pane) in self.workspace.files().iter() {
            for (index, tab) in pane.tabs.iter().enumerate() {
                lines.push(format!(
                    "file-tab {} {} {}{}{} place=main",
                    label(key),
                    tab.kind.name(),
                    tab.path,
                    if index == pane.selected { " selected" } else { "" },
                    if Some(key) == shown.as_ref() { " shown" } else { "" }
                ));
            }
        }
        // 다른 창(파일 분리 창)에 있는 파일 탭: 칸에는 없고, 창 이름·크기·활성·저장하지 않은 표시·내용 요약이 따로 보인다.
        for detached in self.workspace.detached_files() {
            let tab = &detached.tab;
            lines.push(format!("file-tab {} {} {} place=detached", label(&detached.group), tab.kind.name(), tab.path));
            let name = crate::detached_file::file_window_name(&tab.key());
            let window_state = self.detached_file_windows.get(&tab.key()).map_or_else(
                || "window=none".to_string(),
                |handle| {
                    format!(
                        "title={} size={}x{} active={} activations={}",
                        handle.shared.title.borrow(),
                        handle.shared.size.get().0.round(),
                        handle.shared.size.get().1.round(),
                        if handle.shared.active.get() { "yes" } else { "no" },
                        handle.shared.n_activation_requests.get()
                    )
                },
            );
            lines.push(format!(
                "dfile {name} unsaved={} {window_state}",
                if self.unsaved.contains(&tab.key()) { "yes" } else { "no" }
            ));
            let summary = self.file_views.get(&tab.key()).map_or_else(
                || format!("kind={} state=none", tab.kind.name()),
                |content| content.summary(tab.kind, detailed, cx),
            );
            lines.push(format!("dfile-view {name} {summary}{}", self.editing_view_suffix(&tab.path, cx)));
        }
        if let Some(tab) = self.workspace.file_pane().and_then(|pane| pane.tabs.get(pane.selected)) {
            let summary = self.file_views.get(&tab.key()).map_or_else(
                || format!("kind={} state=none", tab.kind.name()),
                |content| content.summary(tab.kind, detailed, cx),
            );
            let untracked = if self.git.is_untracked(&tab.path) { " untracked=yes" } else { "" };
            lines.push(format!(
                "file-view {summary}{untracked}{} external-button={}",
                self.editing_view_suffix(&tab.path, cx),
                if self.file_active() && tab.kind.opens_in_text_editor() { "yes" } else { "no" }
            ));
        }
        lines
    }

    /// Accounts 창이 보이는 내용 요약(대본이 읽는다). 경로나 로그인 값은 싣지 않는다.
    fn accounts_rows(&self) -> Vec<String> {
        self.accounts.model.as_ref().map_or_else(Vec::new, |model| {
            let mut rows = vec![format!(
                "dialog form={} load_failed={} editing={:?} provider={} error={}",
                model.form_visible,
                model.load_failed,
                model.editing,
                model.provider,
                model.error.as_deref().unwrap_or("-")
            )];
            rows.extend(model.profiles.iter().map(|profile| {
                format!(
                    "profile id={} provider={} label={} runtime={}",
                    profile.id,
                    profile.provider,
                    profile.label,
                    crate::accounts::model::runtime_text(profile)
                )
            }));
            rows
        })
    }

    /// 대본의 N번째(1부터) 등록 계정의 식별자.
    fn automation_account_id(
        &self,
        n: Option<usize>,
    ) -> Option<String> {
        let model = self.accounts.model.as_ref()?;
        n.and_then(|n| n.checked_sub(1)).and_then(|index| model.profiles.get(index)).map(|profile| profile.id.clone())
    }

    /// 대본이 부르는 빠른 설정 선택상자 이름.
    fn automation_quick_field(name: &str) -> Option<Field> {
        match name {
            "theme" => Some(Field::Theme),
            "terminalfont" => Some(Field::TerminalFont),
            "interfacefont" => Some(Field::InterfaceFont),
            "shell" => Some(Field::DefaultShell),
            "onquit" => Some(Field::OnQuit),
            "restore" => Some(Field::RestoreOnRestart),
            "permissions" => Some(Field::AgentPermissions),
            "wsllauncher" => Some(Field::WslClaudeLauncher),
            _ => None,
        }
    }

    /// 대본의 `act` 한 줄을 사람이 누른 것과 같은 창 동작으로 실행한다.
    fn automation_action(
        &mut self,
        line: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let number = |index: usize| parts.get(index).and_then(|part| part.parse::<usize>().ok());
        let position = gpui_kit::point(
            gpui_kit::px(crate::automation::menu_anchor::X),
            gpui_kit::px(crate::automation::menu_anchor::Y),
        );
        // N번째 폴더는 화면에 보이는 순서(저장소 묶음 아래로 모인 순서)의 N번째 폴더 행이다.
        let folder_key = |n: Option<usize>| {
            n.and_then(|n| n.checked_sub(1)).and_then(|index| {
                self.workspace
                    .work()
                    .visible_rows(self.workspace.selected(), &self.show_all)
                    .into_iter()
                    .filter_map(|row| {
                        if let paddock_core::work_model::Row::Folder { key, .. } = row { Some(key) } else { None }
                    })
                    .nth(index)
            })
        };
        let group_root = |n: Option<usize>| {
            n.and_then(|n| n.checked_sub(1))
                .and_then(|index| self.workspace.work().groups.get(index))
                .map(|group| group.root)
        };
        match parts.as_slice() {
            ["workadd"] => self.new_terminal_in_new_group(None, window, cx),
            ["envmenu"] => self.open_menu(MenuKind::Environments, position, window, cx),
            ["tabadd"] => self.new_terminal_here(window, cx),
            ["plusmenu"] => {
                let place = self.workspace.new_place();
                self.open_new_terminal_menu(place, position, false, window, cx);
            }
            ["pickermenu"] => self.open_account_picker(position, window, cx),
            ["anotherhold", kind, provider, rest @ ..] => {
                let is_new = rest.first() == Some(&"new");
                let text = rest.iter().skip(usize::from(is_new)).copied().collect::<Vec<_>>().join(" ");
                let kind = match *kind {
                    "handover" => crate::another_ai::held::HeldKind::Handover,
                    "answer" => crate::another_ai::held::HeldKind::Answer,
                    _ => crate::another_ai::held::HeldKind::Question,
                };
                if let Some(id) = self.workspace.selected() {
                    let held = crate::another_ai::held::Held::new(
                        text,
                        kind,
                        "origin".to_string(),
                        (*provider).to_string(),
                        is_new,
                    );
                    self.held.hold(id, held);
                    cx.notify();
                }
            }
            ["anotherpaste"] => {
                if let Some(id) = self.workspace.selected() {
                    self.paste_held(id, window, cx);
                }
            }
            ["anotherdiscard"] => {
                if let Some(id) = self.workspace.selected() {
                    self.discard_held(id, window, cx);
                }
            }
            ["anotherai"] => self.begin_use_another_ai(window, cx),
            ["anothertask", task] => {
                let task = if *task == "handover" {
                    crate::another_ai::dialog_model::Task::Handover
                } else {
                    crate::another_ai::dialog_model::Task::Opinion
                };
                self.another_ai_choose_task(task, window, cx);
            }
            ["anothertarget", key] => self.another_ai_choose_target(key, window, cx),
            ["anotherstart"] => self.commit_another_ai(window, cx),
            ["anotherback"] => {
                if let Some(id) = self.workspace.selected() {
                    match self.back_button_of(id) {
                        Some(crate::another_ai::link_actions::BackButton::Answer) => {
                            self.send_answer_back(id, window, cx)
                        }
                        Some(_) => self.send_selection_back(id, window, cx),
                        None => {}
                    }
                }
            }
            ["anotherlink", origin, provider, marker] => {
                if let (Some(target), Ok(origin)) = (self.workspace.selected(), origin.parse::<u32>()) {
                    let seed = crate::another_ai::dialog_model::LinkSeed {
                        marker: (*marker).to_string(),
                        question: None,
                        answer: "original answer".to_string(),
                        target_tool: "Antigravity".to_string(),
                    };
                    let origin_provider = crate::work::list_view::terminal_state(self, origin)
                        .and_then(|state| state.program)
                        .unwrap_or_else(|| "claude".to_string());
                    self.links.link(
                        target,
                        crate::another_ai::link::Link::new(origin, origin_provider, (*provider).to_string(), seed),
                    );
                    cx.notify();
                }
            }
            ["continuewith", name @ ..] | ["starthere", name @ ..] => {
                let name = name.join(" ");
                let id = self
                    .registered_accounts()
                    .into_iter()
                    .find(|profile| profile.label.eq_ignore_ascii_case(&name))
                    .map(|profile| profile.id);
                let terminal = self.workspace.selected();
                if let (Some(id), Some(terminal)) = (id, terminal) {
                    if parts.first() == Some(&"continuewith") {
                        self.switch_terminal_account(terminal, &id, window, cx);
                    } else {
                        self.start_account_here(terminal, &id, window, cx);
                    }
                }
            }
            // 선택한 탭이 아니라 번호로 고른 터미널에서 계정으로 시작한다(다른 창에 있는 터미널의 계정 시작).
            ["startwin", _, name @ ..] => {
                let name = name.join(" ");
                let id = self
                    .registered_accounts()
                    .into_iter()
                    .find(|profile| profile.label.eq_ignore_ascii_case(&name))
                    .map(|profile| profile.id);
                if let (Some(id), Some(terminal)) = (id, number(1)) {
                    self.start_account_here(terminal as u32, &id, window, cx);
                }
            }
            ["accounts"] => self.open_accounts(window, cx),
            ["acct", "provider", name] => {
                let provider = crate::accounts::model::PROVIDERS.iter().find(|provider| *provider == name).copied();
                if let Some(provider) = provider {
                    self.accounts_set_provider(provider, window, cx);
                }
            }
            ["acct", "runtime", _] => {
                if let Some(index) = number(2) {
                    self.accounts_set_runtime(index, window, cx);
                }
            }
            ["acct", "name", ..] => {
                let text = parts[2..].join(" ");
                if let Some(input) = self.accounts.name_input.clone() {
                    input.update(cx, |state, cx| state.set_value(text, window, cx));
                }
            }
            ["acct", "add"] => self.accounts_add(window, cx),
            ["acct", "showform"] => self.accounts_show_form(window, cx),
            ["acct", "rename", _, ..] => {
                if let Some(id) = self.automation_account_id(number(2)) {
                    self.accounts_begin_rename(&id, window, cx);
                    let text = parts[3..].join(" ");
                    if !text.is_empty()
                        && let Some(input) = self.accounts.rename_input.clone()
                    {
                        input.update(cx, |state, cx| state.set_value(text, window, cx));
                    }
                    self.accounts_save_rename(&id, window, cx);
                }
            }
            ["acct", "remove", _] => {
                if let Some(id) = self.automation_account_id(number(2)) {
                    self.accounts_begin_remove(&id, window, cx);
                    self.accounts_confirm_remove(&id, window, cx);
                }
            }
            ["acct", "open", _] => {
                if let Some(id) = self.automation_account_id(number(2)) {
                    self.accounts_open(&id, window, cx);
                }
            }
            ["acct", "close"] => self.cancel_overlay(window, cx),
            ["menu", "terminal", _] => {
                let id = number(2)
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|index| self.workspace.tabs().get(index))
                    .map(|tab| tab.id);
                if let Some(id) = id {
                    self.open_menu(MenuKind::Terminal(id), position, window, cx);
                }
            }
            ["menu", "filetab", _] => {
                if let Some(index) = number(2).and_then(|n| n.checked_sub(1)) {
                    self.open_menu(MenuKind::FileTab(index), position, window, cx);
                }
            }
            ["menu", "group", _] => {
                if let Some(root) = group_root(number(2)) {
                    self.open_menu(MenuKind::Group(root), position, window, cx);
                }
            }
            ["menu", "folder", _] => {
                if let Some(key) = folder_key(number(2)) {
                    self.open_menu(MenuKind::Folder(key), position, window, cx);
                }
            }
            ["menuitem", ..] => {
                let wanted = parts[1..].join(" ");
                let action = self.menu.as_ref().and_then(|menu| {
                    self.menu_entries(&menu.kind).into_iter().find(|item| item.label == wanted).map(|item| item.action)
                });
                if let Some(action) = action {
                    self.run_menu_action(action, window, cx);
                }
            }
            ["repotoggle", _] => {
                let repo = number(1).and_then(|n| n.checked_sub(1)).and_then(|index| {
                    self.workspace
                        .work()
                        .visible_rows(self.workspace.selected(), &self.show_all)
                        .into_iter()
                        .filter_map(|row| {
                            if let paddock_core::work_model::Row::Repo { key, .. } = row { Some(key) } else { None }
                        })
                        .nth(index)
                });
                if let Some(key) = repo {
                    self.toggle_repo(&key, window, cx);
                }
            }
            ["foldertoggle", _] => {
                if let Some(key) = folder_key(number(1)) {
                    self.toggle_folder(&key, window, cx);
                }
            }
            ["folderadd", _] => {
                if let Some(key) = folder_key(number(1)) {
                    self.new_terminal_in_folder(key, window, cx);
                }
            }
            ["showmore", _] => {
                if let Some(key) = folder_key(number(1)) {
                    self.show_more(&key, window, cx);
                }
            }
            ["selectgroup", _] => {
                if let Some(root) = group_root(number(1)) {
                    self.select_row(RowTarget::Group(root), window, cx);
                }
            }
            ["closegroup", _] => {
                if let Some(root) = group_root(number(1)) {
                    self.request_close_group(root, window, cx);
                }
            }
            ["selecttab", _] => {
                let id = number(1)
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|index| self.workspace.tabs().get(index))
                    .map(|tab| tab.id);
                if let Some(id) = id {
                    self.select_row(RowTarget::Terminal(id), window, cx);
                }
            }
            ["files", _] => {
                let row = number(1).and_then(|n| n.checked_sub(1)).and_then(|index| self.files.rows().get(index));
                if let Some(path) = row.filter(|row| row.is_dir && row.notice.is_none()).map(|row| row.path.clone()) {
                    self.press_file_row(&path, true, window, cx);
                }
            }
            ["filesmenu", _, item @ ..] => {
                let row = number(1).and_then(|n| n.checked_sub(1)).and_then(|index| self.files.rows().get(index));
                if let Some((path, is_dir)) =
                    row.filter(|row| row.notice.is_none()).map(|row| (row.path.clone(), row.is_dir))
                {
                    self.open_entry_menu(&path, is_dir, position, window, cx);
                    let wanted = item.join(" ");
                    let action = self.menu.as_ref().and_then(|menu| {
                        self.menu_entries(&menu.kind)
                            .into_iter()
                            .find(|candidate| candidate.label == wanted)
                            .map(|candidate| candidate.action)
                    });
                    if let Some(action) = action {
                        self.run_menu_action(action, window, cx);
                    }
                }
            }
            ["newfile", name @ ..] | ["newfolder", name @ ..] => {
                self.begin_new_entry(None, parts[0] == "newfolder", window, cx);
                if let Some(input) = self.entry_input.clone() {
                    input.update(cx, |state, cx| state.set_value(name.join(" "), window, cx));
                    self.commit_new_entry(window, cx);
                }
            }
            ["openfile", _] => {
                let row = number(1).and_then(|n| n.checked_sub(1)).and_then(|index| self.files.rows().get(index));
                if let Some(path) = row.filter(|row| !row.is_dir && row.notice.is_none()).map(|row| row.path.clone()) {
                    self.press_file_row(&path, false, window, cx);
                }
            }
            // 열린 파일 내용(편집기)을 눌러 포커스를 주는 것과 같다. 행을 눌러 연 직후에는 목록이 키를 쥐고 있다.
            ["focusfile"] => self.focus_selected(window, cx),
            ["openpath", path @ ..] => self.open_file(&path.join(" "), window, cx),
            ["closefile"] => {
                if let Some(index) = self.workspace.file_pane().map(|pane| pane.selected) {
                    self.close_file_tab(index, window, cx);
                }
            }
            ["filetab", _] => {
                if let Some(index) = number(1).and_then(|n| n.checked_sub(1)) {
                    self.select_file_tab(index, window, cx);
                }
            }
            ["notice", which] => {
                let action = match *which {
                    "reveal" => Some(NoticeAction::ShowInFileManager),
                    "astext" => Some(NoticeAction::OpenAsText),
                    "default" => Some(NoticeAction::OpenWithDefaultApp),
                    _ => None,
                };
                if let (Some(action), Some(path)) = (action, self.selected_file_path()) {
                    self.run_notice_action(action, &path, window, cx);
                }
            }
            ["mdview", name] => {
                if let Some(view) = View::from_name(name) {
                    self.set_markdown_view(view, window, cx);
                }
            }
            ["textscroll", y] => {
                if let (Some(content), Ok(y)) =
                    (self.selected_file_key().and_then(|key| self.file_views.get(&key)), y.parse::<f32>())
                {
                    let editor = match content {
                        FileContent::Text(body) => Some(body.editor.clone()),
                        FileContent::Markdown(body) => body.source.as_ref().map(|source| source.editor.clone()),
                        _ => None,
                    };
                    if let Some(editor) = editor {
                        editor.update(cx, |state, cx| {
                            state.set_scroll_offset(gpui_kit::point(Default::default(), gpui_kit::Pixels::from(-y)), cx)
                        });
                    }
                }
            }
            ["imgzoom"] => {
                if let Some(FileContent::Image(view)) =
                    self.selected_file_key().and_then(|key| self.file_views.get(&key))
                {
                    view.update(cx, |view, cx| view.toggle_zoom(cx));
                }
            }
            ["imgscroll", x, y] => {
                if let (Some(FileContent::Image(view)), Ok(x), Ok(y)) = (
                    self.selected_file_key().and_then(|key| self.file_views.get(&key)),
                    x.parse::<f32>(),
                    y.parse::<f32>(),
                ) {
                    view.update(cx, |view, cx| view.scroll_to(x, y, cx));
                }
            }
            ["pdfzoom", which] => {
                let step = match *which {
                    "in" => Some(Some(true)),
                    "out" => Some(Some(false)),
                    "fit" => Some(None),
                    _ => None,
                };
                if let Some(step) = step {
                    self.zoom_pdf(step, window, cx);
                }
            }
            ["pdfscroll", page] => {
                if let (Some(FileContent::Pdf(view)), Some(index)) = (
                    self.selected_file_key().and_then(|key| self.file_views.get(&key)),
                    page.parse::<usize>().ok().and_then(|n| n.checked_sub(1)),
                ) {
                    view.update(cx, |view, cx| view.scroll_to_page(index, cx));
                }
            }
            ["setfileratio", ratio] => {
                if let (Some(key), Ok(ratio)) = (self.workspace.view_key(), ratio.parse::<f32>()) {
                    self.workspace.set_file_ratio(&key, ratio);
                    self.persist();
                    cx.notify();
                }
            }
            ["resetgap"] => {
                self.tick_gap.1 = Duration::ZERO;
                self.tick_cpu.1 = Duration::ZERO;
                self.tick_cpu.2 = Duration::ZERO;
            }
            ["view", which] => {
                let view = if *which == "scm" { SidebarView::SourceControl } else { SidebarView::Work };
                self.show_sidebar_view(view, window, cx);
            }
            ["gitrefresh"] => self.scm_refresh(window, cx),
            ["stageall"] => self.scm_stage_all(window, cx),
            ["unstageall"] => self.scm_unstage_all(window, cx),
            ["scmtoggle", which] => {
                let group = crate::scm::model::GROUPS.into_iter().find(|group| group.name() == *which);
                if let Some(group) = group {
                    self.scm_toggle_group(group, window, cx);
                }
            }
            ["stage", _] | ["unstage", _] | ["discard", _] | ["scmrow", _] => {
                // N은 화면에 그려진 변경 행(구획 머리 제외)의 번호다. stage는 작업 쪽(병합·변경), unstage는 스테이징된 행, discard는 변경 행만 센다.
                let n = number(1).and_then(|n| n.checked_sub(1));
                let rows: Vec<(crate::scm::model::Group, Change)> = self
                    .git
                    .ready()
                    .map(|repo| {
                        crate::scm::model::GROUPS
                            .into_iter()
                            .flat_map(|group| {
                                crate::scm::model::rows_of(&repo.status, group)
                                    .into_iter()
                                    .map(move |change| (group, change.clone()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let pick = |wanted: &dyn Fn(crate::scm::model::Group) -> bool| {
                    n.and_then(|n| rows.iter().filter(|(group, _)| wanted(*group)).nth(n))
                        .map(|(_, change)| change.clone())
                };
                match parts[0] {
                    "stage" => {
                        if let Some(change) = pick(&|group| group != crate::scm::model::Group::Staged) {
                            self.scm_stage(&change.path, window, cx);
                        }
                    }
                    "unstage" => {
                        if let Some(change) = pick(&|group| group == crate::scm::model::Group::Staged) {
                            self.scm_unstage(&change.path, window, cx);
                        }
                    }
                    "discard" => {
                        if let Some(change) = pick(&|group| group == crate::scm::model::Group::Changes) {
                            self.scm_ask_discard(change, window, cx);
                        }
                    }
                    _ => {
                        if let Some(change) = pick(&|_| true) {
                            self.scm_open_row(&change, window, cx);
                        }
                    }
                }
            }
            ["commit", message @ ..] => {
                if let Some(input) = self.scm.commit_input.clone() {
                    input.update(cx, |state, cx| state.set_value(message.join(" "), window, cx));
                }
                self.scm_commit(window, cx);
            }
            ["search", query @ ..] => {
                if !self.search.open {
                    self.open_search(window, cx);
                }
                if let Some(input) = self.search.input.clone() {
                    input.update(cx, |state, cx| state.set_value(query.join(" "), window, cx));
                    self.run_search(window, cx);
                }
            }
            ["searchrow", _] => {
                let target = number(1)
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|index| self.search.results().match_at(index))
                    .map(|(file, found)| (file.path.clone(), found.line));
                if let Some((path, line)) = target {
                    self.open_file_at(&path, usize::try_from(line).unwrap_or(1), window, cx);
                }
            }
            ["searchopt", name] => self.toggle_search_option(name, window, cx),
            ["searchfile", _] => {
                if let Some(file) = number(1).and_then(|n| n.checked_sub(1)) {
                    self.toggle_search_file(file, cx);
                }
            }
            ["termlink", _] => {
                let target = number(1)
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|index| self.term_links.get(index).map(|(_, target)| target.clone()));
                if let Some(target) = target {
                    self.open_terminal_link(&target, window, cx);
                }
            }
            ["filestoggle"] => self.toggle_files_section(window, cx),
            ["filesrefresh"] => self.refresh_files(window, cx),
            ["splitright"] => self.split_selected(Orientation::Horizontal, window, cx),
            ["splitdown"] => self.split_selected(Orientation::Vertical, window, cx),
            ["sidebar"] => self.toggle_sidebar(window, cx),
            ["quick", "open"] => {
                if !self.quick.open {
                    self.toggle_quick_settings(window, cx);
                }
            }
            ["quick", "close"] => self.close_quick_settings(window, cx),
            ["quick", "choose", field, value @ ..] => {
                if let Some(field) = Self::automation_quick_field(field) {
                    self.quick_choose(field, value.join(" "), window, cx);
                }
            }
            ["quick", "expand", field] => {
                if let Some(field) = Self::automation_quick_field(field) {
                    self.quick_expand(field, cx);
                }
            }
            ["quick", "step", which, delta] => {
                let row = match *which {
                    "zoom" => Row::Zoom,
                    "indent" => Row::SidebarIndent,
                    "memorynoticemb" => Row::MemoryNoticeMinimumMb,
                    _ => Row::FontSize,
                };
                if let Ok(delta) = delta.parse::<i32>() {
                    self.quick_step(row, delta, window, cx);
                }
            }
            ["quick", "sound"] => self.quick_toggle_sound(window, cx),
            ["quick", "memorynotice", state @ ("on" | "off")] => {
                self.quick_settings = Settings::load();
                self.apply_setting(key::MEMORY_NOTICE, Value::Bool(*state == "on"), cx);
            }
            ["quick", "memorynoticemb", delta] => {
                if let Ok(delta) = delta.parse::<i32>() {
                    self.quick_settings = Settings::load();
                    self.quick_step(Row::MemoryNoticeMinimumMb, delta, window, cx);
                }
            }
            // WSL 묻기 창의 답: `on`·`off`는 단추를 누른 것과 같고, `later`는 닫기(`Ask me later`)다.
            ["wsllauncher", answer @ ("on" | "off" | "later")] => {
                if self.overlay == Overlay::WslLauncher {
                    match *answer {
                        "later" => self.cancel_overlay(window, cx),
                        other => self.wsl_launcher_answer(other == "on", window, cx),
                    }
                }
            }
            ["quick", "statusbar", item, state] => {
                let item_key = match *item {
                    "claude" => Some(key::STATUS_BAR_CLAUDE),
                    "codex" => Some(key::STATUS_BAR_CODEX),
                    "agy" => Some(key::STATUS_BAR_AGY),
                    "memory" => Some(key::STATUS_BAR_MEMORY),
                    _ => None,
                };
                if let (Some(item_key), "on" | "off") = (item_key, *state) {
                    self.quick_settings = Settings::load();
                    self.apply_setting(item_key, Value::Bool(*state == "on"), cx);
                }
            }
            ["usageopen", _] => self.open_usage_popup(window, cx),
            ["usageclose"] => self.close_usage_popup(window, cx),
            ["usagesearch", words @ ..] => {
                if let Some(popup) = self.usage_popup.as_ref() {
                    let search = popup.search.clone();
                    search.update(cx, |state, cx| state.set_value(words.join(" "), window, cx));
                    cx.notify();
                }
            }
            ["usagerow", row, "open"] => {
                let target = row.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|index| {
                    self.usage_popup_sections(cx).into_iter().flat_map(|section| section.rows).nth(index)
                });
                if let Some(row) = target {
                    self.usage_popup_open_account(&row.scope, window, cx);
                }
            }
            ["usageretry"] => {
                self.usage_popup_retry();
                cx.notify();
            }
            ["usagemanage"] => self.usage_popup_manage(window, cx),
            ["memoryfake", values @ ..] => {
                // 가짜 메모리 값 주입: `<이 컴퓨터 전체 GiB> <쓸 수 있는 GiB> [<WSL 전체> <WSL 쓸 수 있는 몫> <swap 전체> [<탭 위치> <그 터미널 GiB>]]`.
                let gib = |text: &str| text.parse::<f64>().ok().map(|value| (value * 1024.0 * 1024.0 * 1024.0) as u64);
                let numbers: Vec<Option<u64>> = values.iter().map(|text| gib(text)).collect();
                if let (Some(Some(total)), Some(Some(free))) = (numbers.first(), numbers.get(1)) {
                    let wsl = match (numbers.get(2), numbers.get(3), numbers.get(4)) {
                        (Some(Some(total)), Some(Some(available)), swap) => {
                            let mut wsl = paddock_core::memory_guard::WslMemory {
                                total: *total,
                                available: *available,
                                swap_total: swap.copied().flatten().unwrap_or(0),
                                ..Default::default()
                            };
                            if let (Some(position), Some(Some(bytes))) =
                                (values.get(5).and_then(|text| text.parse::<usize>().ok()), numbers.get(6))
                                && let Some(tab) =
                                    position.checked_sub(1).and_then(|index| self.workspace.tabs().get(index))
                            {
                                wsl.terminals.insert(tab.id, *bytes);
                            }
                            Some(wsl)
                        }
                        _ => None,
                    };
                    self.memory.injected = Some(crate::usage::memory::Injected { system: Some((*total, *free)), wsl });
                    let workspace = &self.workspace;
                    self.memory.refresh(&|id| workspace.tab(id).map(|tab| workspace.name(tab.id).to_string()));
                    cx.notify();
                }
            }
            ["memorygoto"] => {
                if let Some((id, _)) = self.memory.notice.as_ref().and_then(|notice| notice.target.clone()) {
                    self.memory_go_to(id, window, cx);
                }
            }
            ["memoryclose"] => {
                self.memory.dismiss();
                cx.notify();
            }
            ["usagerefresh"] => {
                self.usage.refresh(false);
                cx.notify();
            }
            ["quick", "quitstop"] => self.quit_and_stop_all(window, cx),
            ["setsplit", path, sizes @ ..] => {
                let path: Vec<usize> = if *path == "-" {
                    Vec::new()
                } else {
                    path.split('.').filter_map(|part| part.parse().ok()).collect()
                };
                let sizes: Vec<f64> = sizes.iter().filter_map(|size| size.parse().ok()).collect();
                self.workspace.resize_split(&path, sizes);
                self.persist();
                cx.notify();
            }
            ["detachsize", _, _] => {
                if let (Some(width), Some(height)) = (number(1), number(2)) {
                    crate::automation::set_detach_size((width as u32, height as u32));
                }
            }
            ["movetowindow", "file", key] => {
                if let Some((group, index)) = self.workspace.find_file_tab(key) {
                    self.move_file_to_new_window(group, index, None, window, cx);
                }
            }
            ["movetowindow", _] => {
                if let Some(id) = number(1) {
                    self.move_to_new_window(id as u32, None, window, cx);
                }
            }
            ["dragfile", index] => {
                // 파일 탭을 창 밖에 놓은 것과 같은 길(끌기 상태 → 창 밖 놓기)로 새 창에 뗀다. `dragfile <번호> inside`는 칸 위에 놓은 것(아무 일 없어야 한다).
                if let Ok(index) = index.parse::<usize>() {
                    let viewport = window.viewport_size();
                    self.file_drag = Some(crate::tab_drag_model::FileDrag::new(index, (40.0, 40.0)));
                    self.finish_file_release((f32::from(viewport.width) + 40.0, 120.0), window, cx);
                }
            }
            ["dragfile", index, "inside"] => {
                if let Ok(index) = index.parse::<usize>() {
                    self.file_drag = Some(crate::tab_drag_model::FileDrag::new(index, (40.0, 40.0)));
                    self.finish_file_release((600.0, 400.0), window, cx);
                }
            }
            ["resizewin", "file", key, width, height] => {
                if let (Ok(width), Ok(height)) = (width.parse::<f32>(), height.parse::<f32>()) {
                    self.resize_detached_file(key, width, height, cx);
                }
            }
            ["moveback", "file", key] => self.move_file_back(key, window, cx),
            ["windowclose", "file", key] => self.post_close_to_detached_file(key, cx),
            ["detachedclose", "file", key] => self.request_close_detached_file(key, window, cx),
            ["detachedmenu", "file", key] => self.open_detached_file_menu(key, cx),
            ["detachedmenuitem", "file", key, label @ ..] => {
                self.run_detached_file_menu_item(key, &label.join(" "), window, cx)
            }
            ["activatewindow", "file", key] => self.activate_detached_file(key, cx),
            ["dragtab", _, ..] => self.automation_drag(false, &parts[1..], window, cx),
            ["dragback", _, ..] => self.automation_drag(true, &parts[1..], window, cx),
            ["moveback", _] => {
                if let Some(id) = number(1) {
                    self.move_back(id as u32, None, window, cx);
                }
            }
            ["activatewindow", _] => {
                if let Some(id) = number(1) {
                    self.activate_detached(id as u32, cx);
                }
            }
            ["windowclose", _] => {
                if let Some(id) = number(1) {
                    self.post_close_to_detached(id as u32, cx);
                }
            }
            ["detachedclose", _] => {
                if let Some(id) = number(1) {
                    self.request_close_from_detached(id as u32, window, cx);
                }
            }
            ["resizewin", _, _, _] => {
                if let (Some(id), Some(width), Some(height)) = (number(1), number(2), number(3)) {
                    self.resize_detached(id as u32, width as f32, height as f32, cx);
                }
            }
            ["detachedmenu", _] => {
                if let Some(id) = number(1) {
                    self.open_detached_menu(id as u32, cx);
                }
            }
            ["detachedmenuitem", _, ..] => {
                if let Some(id) = number(1) {
                    self.run_detached_menu_item(id as u32, &parts[2..].join(" "), window, cx);
                }
            }
            ["confirm"] => self.confirm_overlay(window, cx),
            // 종료 묻기의 "Stop all and quit" 단추와 같은 선택.
            ["quitstop"] => self.choose_quit(OnQuit::Stop, window, cx),
            ["cancel"] => self.cancel_overlay(window, cx),
            other => {
                if !self.sync_action(other, window, cx)
                    && !self.editing_action(other, window, cx)
                    && !self.quick_open_action(other, window, cx)
                    && !self.replace_action(other, window, cx)
                {
                    crate::automation::event(&format!("act: unknown action {other:?}"));
                }
            }
        }
    }
}
