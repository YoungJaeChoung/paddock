//! 비차단 선제 감시(Watchdog)와 원본 무영향 읽기 전용 Fork 질문의 창 동작.
//!
//! 작업 스레드에서 `fork_runner`를 실행하므로 작업자 탭과 감수자 기존 탭 모두 멈추지 않는다.
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::Context;
use paddock_core::agent_account::Runtime;
use paddock_core::agent_provider::Providers;
use paddock_core::another_ai::fork::{ForkTarget, kickoff_prompt, troublemaker_prompt};
use paddock_core::another_ai::mcp_bridge::TabSummary;
use paddock_core::another_ai::placement::is_resting;
use paddock_core::another_ai::watchdog::{WatchdogAction, WatchdogConfig, WatchdogState};
use paddock_protocol::shared_config::native_profile_directory;

use super::context::{read_git_diff, read_turns};
use super::dialog_model::{OpenTab, Target};
use super::fork_runner::{run_fork_check, run_fork_raw};
use super::held::{Held, HeldKind, agent_now_of};
use super::mcp_server::{PartnerMcpServer, QueuedPartnerAsk};
use super::read::turns_source_of;
use super::watchdogs::snapshot_fingerprint;
use crate::agent_view::account_label;
use crate::usage::wsl;
use crate::window_view::WorkWindow;
use crate::work::list_view::terminal_state;

fn profile_config_dir(profile: &paddock_core::agent_account::AccountProfile) -> Option<String> {
    match profile.runtime {
        Runtime::Native => Some(native_profile_directory(profile)),
        Runtime::Wsl => {
            let (_, mapping) = wsl::mapping_of(profile.wsl_distribution.as_deref())?;
            Some(format!(
                "{}/.paddock/agent-profiles/{}/{}",
                mapping.linux_home.trim_end_matches('/'),
                profile.id,
                profile.provider
            ))
        }
    }
}

/// 읽기 전용 Fork 감수 1회 최대 대기 시간.
const FORK_CHECK_TIMEOUT: Duration = Duration::from_secs(75);
/// 기본 자동 감수 기준(킥오프가 아직 끝나지 않았거나 실패했을 때의 안전한 기본값).
const DEFAULT_AUTO_CHECK_CRITERIA: &str =
    "- Critical bugs, runtime collisions, or broken core assumptions\n- Data leakage or look-ahead bias in experiments\n- Stuck loops repeating failed attempts";

fn now_epoch_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// UI 스레드에서 파일·WSL 조회 없이 즉시 복사해 작업 스레드로 넘길 감수자 탭 정보.
#[derive(Clone)]
struct ForkTerminalSnapshot {
    state: paddock_protocol::message::TerminalState,
    shell: String,
    runtime: Runtime,
    wsl_distribution: Option<String>,
    fallback_cwd: String,
}

fn resolve_fork_target(snap: &ForkTerminalSnapshot) -> Option<ForkTarget> {
    let provider = snap.state.program.clone()?;
    let session_id = snap.state.conversation.as_ref().map(|c| c.session_id.clone());
    let config_dir = snap
        .state
        .conversation
        .as_ref()
        .and_then(|c| c.config_dir.clone())
        .or_else(|| snap.state.account.as_ref().and_then(|scope| scope.profile.as_ref()).and_then(profile_config_dir));
    let session_age_secs = turns_source_of(&snap.state, &snap.shell, snap.wsl_distribution.as_deref())
        .and_then(|src| std::fs::metadata(src.path()).ok())
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .map(|age| age.as_secs());
    let cwd = snap
        .state
        .cwd
        .clone()
        .filter(|c| !c.is_empty())
        .or_else(|| (!snap.fallback_cwd.is_empty()).then(|| snap.fallback_cwd.clone()));
    Some(ForkTarget {
        provider,
        session_id,
        config_dir,
        isolated_dir: None,
        cwd,
        runtime: snap.runtime,
        wsl_distribution: snap.wsl_distribution.clone(),
        session_age_secs,
    })
}

impl WorkWindow {
    /// 창을 연 `origin`을 제외하고 현재 열려 있는 다른 AI 터미널 탭 목록.
    pub(crate) fn open_ai_tabs_except(
        &self,
        origin: u32,
    ) -> Vec<OpenTab> {
        let mut tabs = Vec::new();
        for tab in self.workspace.tabs() {
            if tab.id == origin {
                continue;
            }
            let Some(state) = terminal_state(self, tab.id) else { continue };
            if !state.is_agent {
                continue;
            }
            let Some(provider) = state.program.as_deref().filter(|p| Providers::find(p).is_some()) else {
                continue;
            };
            tabs.push(OpenTab {
                terminal_id: tab.id,
                name: self.workspace.name(tab.id).to_string(),
                provider: provider.to_string(),
                account_label: account_label(Some(&state)),
                is_resting: is_resting(&agent_now_of(&state)),
            });
        }
        tabs
    }

    /// UI 스레드에서 디스크·WSL 조회 없이 열려 있는 터미널 `id`의 스냅샷만 복사한다.
    fn fork_snapshot_for_terminal(
        &self,
        id: u32,
        fallback_cwd: &str,
    ) -> Option<ForkTerminalSnapshot> {
        let state = terminal_state(self, id)?;
        let (shell, runtime, wsl_distribution) = self
            .workspace
            .tab(id)
            .map(|tab| {
                let sh = tab.content.session.shell.clone();
                let rt = if sh == "wsl" { Runtime::Wsl } else { Runtime::Native };
                (sh, rt, tab.content.session.wsl_distribution.clone())
            })
            .unwrap_or_else(|| (String::new(), Runtime::Native, None));
        Some(ForkTerminalSnapshot {
            state,
            shell,
            runtime,
            wsl_distribution,
            fallback_cwd: fallback_cwd.to_string(),
        })
    }

    /// 열려 있는 기존 탭을 원본 무영향 읽기 전용 Fork로 1회 질문하고 원문 답변을 원래 터미널로 돌려보낸다.
    pub(crate) fn start_fork_opinion(
        &mut self,
        origin: u32,
        open_tab: OpenTab,
        text: String,
        folder: String,
        cx: &mut Context<Self>,
    ) {
        let Some(snap) = self.fork_snapshot_for_terminal(open_tab.terminal_id, &folder) else {
            self.status = Some(format!("Could not read session info for {}.", open_tab.name));
            cx.notify();
            return;
        };
        let reviewer_name = open_tab.name.clone();
        let origin_provider = terminal_state(self, origin).and_then(|s| s.program).unwrap_or_default();
        self.status = Some(format!("Asking {reviewer_name} via read-only fork\u{2026}"));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let target = resolve_fork_target(&snap)
                        .ok_or_else(|| "Could not resolve fork target for terminal".to_string())?;
                    run_fork_raw(&target, &text, FORK_CHECK_TIMEOUT)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(run) if !run.text.trim().is_empty() => {
                        let reply = format!(
                            "Another AI ({reviewer_name}, read-only fork) answered:\n\n{}",
                            run.text.trim()
                        );
                        if this.held.get(origin).is_none() && this.open_terminal_name(origin).is_some() {
                            this.held.hold(
                                origin,
                                Held::new(reply, HeldKind::Answer, reviewer_name.clone(), origin_provider, false),
                            );
                            this.status = Some(format!("Received read-only fork answer from {reviewer_name}."));
                        } else {
                            let preview: String = run.text.trim().chars().take(160).collect();
                            this.status = Some(format!("{reviewer_name} (fork): {preview}"));
                        }
                    }
                    Ok(_) => {
                        this.status = Some(format!("{reviewer_name} (fork) returned an empty answer."));
                    }
                    Err(err) => {
                        this.status = Some(format!("Fork opinion failed: {err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 비차단 선제 감시(Watchdog)를 시작한다. 기준이 비어 있으면 감수자 Fork로 1회 자동 생성한다.
    pub(crate) fn start_auto_check(
        &mut self,
        origin: u32,
        open_tab: Option<OpenTab>,
        target: Option<Target>,
        criteria: Option<String>,
        folder: String,
        cx: &mut Context<Self>,
    ) {
        let reviewer_id = open_tab.as_ref().map(|t| t.terminal_id);
        let reviewer_snap = reviewer_id.and_then(|id| self.fork_snapshot_for_terminal(id, &folder));
        let reviewer_profile = target.as_ref().and_then(|t| t.scope.profile.clone());
        let (reviewer_provider, reviewer_runtime, reviewer_wsl_distribution, reviewer_label) =
            if let Some(tab) = &open_tab {
                let (rt, dist) = reviewer_snap
                    .as_ref()
                    .map(|s| (s.runtime, s.wsl_distribution.clone()))
                    .unwrap_or((Runtime::Native, None));
                (tab.provider.clone(), rt, dist, tab.name.clone())
            } else if let Some(t) = &target {
                let (rt, dist) = t
                    .scope
                    .profile
                    .as_ref()
                    .map(|p| (p.runtime, p.wsl_distribution.clone()))
                    .unwrap_or((Runtime::Native, None));
                (t.provider.clone(), rt, dist, t.name.clone())
            } else {
                return;
            };
        let native_cfg = reviewer_profile
            .as_ref()
            .filter(|p| p.runtime == Runtime::Native)
            .map(native_profile_directory)
            .or_else(|| reviewer_snap.as_ref().and_then(|s| s.state.conversation.as_ref().and_then(|c| c.config_dir.clone())));
        let initial_criteria = criteria.clone().unwrap_or_else(|| DEFAULT_AUTO_CHECK_CRITERIA.to_string());
        let state = WatchdogState::new(
            origin,
            reviewer_id,
            reviewer_provider.clone(),
            native_cfg.clone(),
            reviewer_runtime,
            reviewer_wsl_distribution.clone(),
            initial_criteria,
            0,
            WatchdogConfig::default(),
        );
        self.watchdogs.start(state);
        if self.mcp_server.is_none() {
            self.mcp_server = PartnerMcpServer::start(self.mcp_snapshot.clone()).ok();
        }
        if let Some(server) = &self.mcp_server {
            let _ = server.write_partner_mcp_config(origin);
        }
        self.status = Some(format!("Auto-check started with {reviewer_label} (0/5)"));
        cx.notify();

        // WSL 계정 config_dir 해석 및 (기준 미입력 시) 1회 자동 체크리스트 생성은 작업 스레드에서 처리한다.
        let needs_kickoff = criteria.is_none();
        let needs_wsl_cfg = native_cfg.is_none() && reviewer_profile.as_ref().is_some_and(|p| p.runtime == Runtime::Wsl);
        if needs_kickoff || needs_wsl_cfg {
            let folder_clone = folder.clone();
            let provider_clone = reviewer_provider.clone();
            let dist_clone = reviewer_wsl_distribution.clone();
            cx.spawn(async move |this, cx| {
                let (resolved_cfg, generated) = cx
                    .background_executor()
                    .spawn(async move {
                        let resolved_cfg = reviewer_profile.as_ref().and_then(profile_config_dir).or(native_cfg);
                        let generated = if needs_kickoff {
                            let diff = read_git_diff(&folder_clone).map(|d| d.text).unwrap_or_default();
                            if diff.is_empty() {
                                None
                            } else {
                                let fork_target = reviewer_snap
                                    .as_ref()
                                    .and_then(resolve_fork_target)
                                    .unwrap_or(ForkTarget {
                                        provider: provider_clone,
                                        session_id: None,
                                        config_dir: resolved_cfg.clone(),
                                        isolated_dir: None,
                                        cwd: (!folder_clone.is_empty()).then_some(folder_clone.clone()),
                                        runtime: reviewer_runtime,
                                        wsl_distribution: dist_clone,
                                        session_age_secs: None,
                                    });
                                let prompt = kickoff_prompt(&diff);
                                run_fork_raw(&fork_target, &prompt, FORK_CHECK_TIMEOUT)
                                    .ok()
                                    .map(|r| r.text.trim().to_string())
                                    .filter(|t| !t.is_empty())
                            }
                        } else {
                            None
                        };
                        (resolved_cfg, generated)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(wd) = this.watchdogs.get_mut(origin) {
                        if wd.reviewer_config_dir.is_none() && resolved_cfg.is_some() {
                            wd.reviewer_config_dir = resolved_cfg;
                        }
                        if let Some(criteria_text) = generated {
                            wd.criteria = criteria_text;
                            cx.notify();
                        }
                    }
                });
            })
            .detach();
        }
    }

    /// 대기 중인 감수 지적(`pending_issue`)을 작업자 탭의 입력 줄로 넘기고 지문을 흡수해 감시를 재개한다.
    pub(crate) fn send_watchdog_issue(
        &mut self,
        origin: u32,
        cx: &mut Context<Self>,
    ) {
        let Some(reason) = self.watchdogs.get(origin).and_then(|wd| wd.pending_issue.clone()) else { return };
        let origin_provider = terminal_state(self, origin).and_then(|s| s.program).unwrap_or_default();
        let state_version = self
            .workspace
            .tab(origin)
            .map(|tab| tab.content.session.grid.shared.state_version.load(std::sync::atomic::Ordering::Relaxed))
            .unwrap_or(0);
        let folder = terminal_state(self, origin).and_then(|s| s.cwd).unwrap_or_default();
        let fp = snapshot_fingerprint(state_version as usize, "", &folder);
        if this_can_hold(self, origin) {
            let msg = format!("Auto-check flagged a critical issue:\n{reason}");
            self.held.hold(origin, Held::new(msg, HeldKind::Answer, "Auto-check".to_string(), origin_provider, false));
            if let Some(wd) = self.watchdogs.get_mut(origin) {
                wd.absorb_fingerprint(fp);
            }
            self.status = Some("Queued auto-check feedback for this terminal.".to_string());
            cx.notify();
        } else {
            self.status = Some(
                "This terminal still holds text that was not pasted. Paste or discard it first.".to_string(),
            );
            cx.notify();
        }
    }

    /// 대기 중인 감수 지적을 무시하고 감시를 재개한다.
    pub(crate) fn dismiss_watchdog_issue(
        &mut self,
        origin: u32,
        cx: &mut Context<Self>,
    ) {
        if let Some(wd) = self.watchdogs.get_mut(origin) {
            wd.dismiss_issue();
            self.status = Some("Dismissed auto-check issue.".to_string());
            cx.notify();
        }
    }

    /// 진행 중인 선제 감시를 종료한다.
    pub(crate) fn stop_watchdog(
        &mut self,
        origin: u32,
        cx: &mut Context<Self>,
    ) {
        if self.watchdogs.stop(origin).is_some() {
            self.status = Some("Stopped Auto-check.".to_string());
            cx.notify();
        }
    }

    /// 로컬 MCP 서버가 아직 안 떠 있으면 1회 기동하고, 최신 열린 탭·감시 상태를 동기화한 뒤
    /// 작업자 AI가 보낸 비동기 파트너 질문(`ask_partner_async`)을 꺼내 백그라운드 Fork로 실행한다.
    fn pump_mcp_partner(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        if self.mcp_server.is_none() {
            self.mcp_server = PartnerMcpServer::start(self.mcp_snapshot.clone()).ok();
        }
        let mut tabs = Vec::new();
        for tab in self.workspace.tabs() {
            let Some(state) = terminal_state(self, tab.id) else { continue };
            if !state.is_agent {
                continue;
            }
            let Some(provider) = state.program.as_deref().filter(|p| Providers::find(p).is_some()) else {
                continue;
            };
            tabs.push(TabSummary {
                terminal_id: tab.id,
                name: self.workspace.name(tab.id).to_string(),
                provider: provider.to_string(),
                is_resting: is_resting(&agent_now_of(&state)),
            });
        }
        let asks: Vec<QueuedPartnerAsk> = if let Ok(mut snap) = self.mcp_snapshot.lock() {
            snap.tabs = tabs;
            snap.statuses.clear();
            for origin in self.watchdogs.ids() {
                if let Some(st) = self.watchdogs.partner_status(origin) {
                    snap.statuses.insert(origin, st);
                }
            }
            snap.pop_runnable_asks(2)
        } else {
            Vec::new()
        };
        for ask in asks {
            self.dispatch_mcp_ask(ask, cx);
        }
    }

    fn dispatch_mcp_ask(
        &mut self,
        ask: QueuedPartnerAsk,
        cx: &mut Context<Self>,
    ) {
        let origin = ask.origin_terminal;
        let folder = terminal_state(self, origin).and_then(|s| s.cwd).unwrap_or_default();
        let target_id = ask
            .target_terminal
            .or_else(|| self.watchdogs.get(origin).and_then(|wd| wd.reviewer_terminal));
        let Some(target_id) = target_id else {
            if let Ok(mut snap) = self.mcp_snapshot.lock() {
                snap.finish_in_flight(origin);
            }
            return;
        };
        let Some(snap) = self.fork_snapshot_for_terminal(target_id, &folder) else {
            if let Ok(mut snap) = self.mcp_snapshot.lock() {
                snap.finish_in_flight(origin);
            }
            return;
        };
        let reviewer_name = self.workspace.name(target_id).to_string();
        let prompt = troublemaker_prompt(&ask.question, &ask.summary);
        let shared = self.mcp_snapshot.clone();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let target = resolve_fork_target(&snap)
                        .ok_or_else(|| "Could not resolve partner fork target".to_string())?;
                    run_fork_check(&target, &prompt, FORK_CHECK_TIMEOUT)
                })
                .await;
            if let Ok(mut guard) = shared.lock() {
                guard.finish_in_flight(origin);
            }
            let _ = this.update(cx, |this, cx| {
                if let Ok(run) = outcome
                    && let paddock_core::another_ai::fork::CheckVerdict::IssueHigh { reason } = run.verdict
                {
                    if let Some(wd) = this.watchdogs.get_mut(origin) {
                        wd.pending_issue = Some(reason.clone());
                    }
                    this.status = Some(format!("[!] {reviewer_name} (partner): {reason}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 200ms 루프에서 실행 중인 선제 감시들을 점검하고, 변화+간격 조건이 맞으면 백그라운드 읽기 전용 Fork 감수를 띄운다.
    pub(crate) fn pump_watchdogs(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        self.pump_mcp_partner(cx);
        let now = now_epoch_secs();
        for origin in self.watchdogs.ids() {
            let Some(origin_state) = terminal_state(self, origin) else { continue };
            let Some((shell, distribution, state_version)) = self.workspace.tab(origin).map(|tab| {
                (
                    tab.content.session.shell.clone(),
                    tab.content.session.wsl_distribution.clone(),
                    tab.content.session.grid.shared.state_version.load(std::sync::atomic::Ordering::Relaxed),
                )
            }) else {
                continue;
            };
            let folder = origin_state.cwd.clone().unwrap_or_default();
            // 빠른 1차 지문: state_version이 안 바뀌었으면 디스크/git을 아예 읽지 않는다(0 I/O, 0 토큰).
            let quick_fp = snapshot_fingerprint(state_version as usize, "", &folder);
            let Some((criteria, reviewer_id, reviewer_provider, reviewer_config_dir, reviewer_runtime, reviewer_wsl_distribution)) = self
                .watchdogs
                .get(origin)
                .filter(|wd| wd.should_trigger(now, quick_fp))
                .map(|wd| {
                    (
                        wd.criteria.clone(),
                        wd.reviewer_terminal,
                        wd.reviewer_provider.clone(),
                        wd.reviewer_config_dir.clone(),
                        wd.reviewer_runtime,
                        wd.reviewer_wsl_distribution.clone(),
                    )
                })
            else {
                continue;
            };
            let reviewer_snap = reviewer_id.and_then(|id| self.fork_snapshot_for_terminal(id, &folder));
            let origin_provider = origin_state.program.clone().unwrap_or_default();
            if let Some(wd_mut) = self.watchdogs.get_mut(origin) {
                wd_mut.begin_check();
            }

            cx.spawn(async move |this, cx| {
                let outcome = cx
                    .background_executor()
                    .spawn(async move {
                        let fork_target = reviewer_snap
                            .as_ref()
                            .and_then(resolve_fork_target)
                            .unwrap_or(ForkTarget {
                                provider: reviewer_provider,
                                session_id: None,
                                config_dir: reviewer_config_dir,
                                isolated_dir: None,
                                cwd: (!folder.is_empty()).then_some(folder.clone()),
                                runtime: reviewer_runtime,
                                wsl_distribution: reviewer_wsl_distribution,
                                session_age_secs: None,
                            });
                        let turns_text = turns_source_of(&origin_state, &shell, distribution.as_deref())
                            .and_then(|src| read_turns(&src))
                            .map(|turns| {
                                turns
                                    .iter()
                                    .rev()
                                    .take(3)
                                    .rev()
                                    .map(|t| format!("User: {}\nAI: {}", t.human, t.answer.as_deref().unwrap_or("")))
                                    .collect::<Vec<_>>()
                                    .join("\n---\n")
                            })
                            .unwrap_or_default();
                        let diff_text = if folder.is_empty() {
                            String::new()
                        } else {
                            read_git_diff(&folder).map(|d| d.text).unwrap_or_default()
                        };
                        let snapshot = format!("Recent turns:\n{turns_text}\n\nGit diff:\n{diff_text}");
                        let prompt = troublemaker_prompt(&criteria, &snapshot);
                        run_fork_check(&fork_target, &prompt, FORK_CHECK_TIMEOUT)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let finish_now = now_epoch_secs();
                    let action = {
                        let Some(wd) = this.watchdogs.get_mut(origin) else { return };
                        match outcome {
                            Ok(run) => wd.on_verdict(finish_now, quick_fp, run.verdict),
                            Err(err) => wd.on_error(finish_now, err),
                        }
                    };
                    match action {
                        WatchdogAction::Silent => {}
                        WatchdogAction::NotifyIssue(reason) => {
                            this.status = Some(format!("[!] Auto-check issue: {reason}"));
                            cx.notify();
                        }
                        WatchdogAction::InjectToOrigin(reason) => {
                            if this_can_hold(this, origin) {
                                let msg = format!("Auto-check flagged a critical issue:\n{reason}");
                                this.held.hold(
                                    origin,
                                    Held::new(msg, HeldKind::Answer, "Auto-check".to_string(), origin_provider, false),
                                );
                                if let Some(wd) = this.watchdogs.get_mut(origin) {
                                    wd.absorb_fingerprint(quick_fp);
                                }
                                this.status = Some(format!("[!] Auto-check sent feedback: {reason}"));
                            } else {
                                this.status = Some(format!(
                                    "[!] Auto-check issue ready (clear held text first): {reason}"
                                ));
                            }
                            cx.notify();
                        }
                        WatchdogAction::NotifyFailure(err) => {
                            this.status = Some(format!("Auto-check paused after failures: {err}"));
                            cx.notify();
                        }
                    }
                });
            })
            .detach();
        }
    }
}

fn this_can_hold(
    window: &WorkWindow,
    origin: u32,
) -> bool {
    window.held.get(origin).is_none() && window.open_terminal_name(origin).is_some()
}
