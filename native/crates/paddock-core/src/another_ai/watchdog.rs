//! 비차단 선제 감시(Watchdog) 상태 기계: 변화 감지, 예산 상한, 연속 실패 알림, 자기 반응 루프 방지.
//!
//! 시간과 프로세스를 모른다. 현재 시각(`now_secs`)과 작업 스냅샷 지문(`fingerprint`)을 받아 실행 여부와 결과를 판정한다.
use serde::{Deserialize, Serialize};

use crate::agent_account::Runtime;

use super::fork::CheckVerdict;

/// 연속 실패 시 감시를 일시정지하고 사용자에게 알리는 기본 횟수.
pub const DEFAULT_FAILURE_LIMIT: usize = 2;
/// 메모리에 보관할 최근 감수 기록 최대 건수.
pub const MAX_HISTORY_ENTRIES: usize = 10;

/// 최근 감수 1건의 판정 종류.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckOutcome {
    Ok,
    IssueLow,
    IssueHigh,
    Error,
}

impl CheckOutcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::IssueLow => "LOW",
            Self::IssueHigh => "ISSUE",
            Self::Error => "ERROR",
        }
    }
}

/// 감수 1회 실행 기록(상태 패널에서 최근 결과·소요시간·사유를 보여 주는 데 쓴다).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckLogEntry {
    /// 실행 완료 시각(Unix epoch 초).
    pub at_secs: u64,
    pub outcome: CheckOutcome,
    pub elapsed_ms: Option<u64>,
    pub is_forked: Option<bool>,
    pub message: String,
}

/// 감시 설정.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchdogConfig {
    /// 감시 사이의 최소 간격(초). 기본 10분(600초).
    pub min_interval_secs: u64,
    /// 세션당 최대 정상 감시 횟수(쿼터 보호 상한). 기본 5회.
    pub max_checks: usize,
    /// `ISSUE_HIGH` 발견 시 작업자 탭에 자동 주입할지 여부. 기본 `false`(알림 후 사용자 승인).
    pub auto_inject_high: bool,
    /// 연속 실패가 이 횟수에 도달하면 감시를 멈추고 사용자에게 알린다.
    pub max_consecutive_failures: usize,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            min_interval_secs: 600,
            max_checks: 5,
            auto_inject_high: false,
            max_consecutive_failures: DEFAULT_FAILURE_LIMIT,
        }
    }
}

/// 감시 결과에 따라 UI/실행기가 취할 행동.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchdogAction {
    /// 정상 또는 경미한 지적: 작업자를 방해하지 않고 상태 줄 시각만 갱신한다.
    Silent,
    /// 치명적 이상 발견: 배지·팝오버로 알리고 사용자 승인을 기다린다.
    NotifyIssue(String),
    /// 치명적 이상 발견 + 자동 주입 허용: 작업자 탭의 다음 쉬는 시점에 전달한다.
    InjectToOrigin(String),
    /// 연속 실패 한도 도달: 인증 만료·한도 초과 등 오류를 알리고 일시정지한다.
    NotifyFailure(String),
}

/// 터미널 하나에 붙은 선제 감시 상태.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchdogState {
    pub origin_terminal: u32,
    pub reviewer_terminal: Option<u32>,
    /// 화면에 보일 감수자 표시 이름(예: `paddock-review` 또는 `Claude · Main`).
    pub reviewer_label: String,
    /// `reviewer_terminal`이 없거나 닫혔을 때 새 세션으로 fallback할 감수자 도구(`claude`·`agy`·`codex`).
    pub reviewer_provider: String,
    /// 새 세션 fallback 시 쓸 계정 설정 폴더(`CLAUDE_CONFIG_DIR`·`CODEX_HOME`·`--gemini_dir`).
    pub reviewer_config_dir: Option<String>,
    /// 감수자 실행 환경(`Native`·`Wsl`).
    pub reviewer_runtime: Runtime,
    /// WSL 배포판 이름.
    pub reviewer_wsl_distribution: Option<String>,
    pub criteria: String,
    pub config: WatchdogConfig,
    pub checks_done: usize,
    pub consecutive_failures: usize,
    pub is_running: bool,
    pub is_paused: bool,
    pub last_checked_at: Option<u64>,
    pub last_seen_fingerprint: u64,
    pub pending_issue: Option<String>,
    /// 최근 감수 실행 기록(오래된 것부터 최대 `MAX_HISTORY_ENTRIES`건).
    pub history: Vec<CheckLogEntry>,
}

impl WatchdogState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        origin_terminal: u32,
        reviewer_terminal: Option<u32>,
        reviewer_label: String,
        reviewer_provider: String,
        reviewer_config_dir: Option<String>,
        reviewer_runtime: Runtime,
        reviewer_wsl_distribution: Option<String>,
        criteria: String,
        initial_fingerprint: u64,
        config: WatchdogConfig,
    ) -> Self {
        Self {
            origin_terminal,
            reviewer_terminal,
            reviewer_label,
            reviewer_provider,
            reviewer_config_dir,
            reviewer_runtime,
            reviewer_wsl_distribution,
            criteria,
            config,
            checks_done: 0,
            consecutive_failures: 0,
            is_running: false,
            is_paused: false,
            last_checked_at: None,
            last_seen_fingerprint: initial_fingerprint,
            pending_issue: None,
            history: Vec::new(),
        }
    }

    fn push_history(
        &mut self,
        entry: CheckLogEntry,
    ) {
        if self.history.len() >= MAX_HISTORY_ENTRIES {
            self.history.remove(0);
        }
        self.history.push(entry);
    }

    /// 다음 자동 감시 가능 시각까지 남은 초. 지금 바로 가능하면 0이다.
    pub fn next_check_in_secs(
        &self,
        now_secs: u64,
    ) -> u64 {
        let Some(last) = self.last_checked_at else { return 0 };
        self.config.min_interval_secs.saturating_sub(now_secs.saturating_sub(last))
    }

    /// 지금 선제 감시를 실행해야 하는가.
    ///
    /// 일시정지·실행 중·미승인 지적 대기 중·상한 도달·변화 없음·최소 간격 미충족 중 하나라도 걸리면 실행하지 않아 0 토큰을 유지한다.
    pub fn should_trigger(
        &self,
        now_secs: u64,
        current_fingerprint: u64,
    ) -> bool {
        if self.is_paused
            || self.is_running
            || self.pending_issue.is_some()
            || self.checks_done >= self.config.max_checks
        {
            return false;
        }
        if current_fingerprint == self.last_seen_fingerprint {
            return false;
        }
        self.last_checked_at.is_none_or(|last| now_secs.saturating_sub(last) >= self.config.min_interval_secs)
    }

    /// 감시 실행을 시작한다.
    pub fn begin_check(&mut self) {
        self.is_running = true;
    }

    /// 감수 결과를 반영하고 최근 기록에 남긴다.
    ///
    /// `Unparseable`은 오류로 취급해 `checks_done`을 소진하지 않고 연속 실패를 센다.
    pub fn on_verdict(
        &mut self,
        now_secs: u64,
        checked_fingerprint: u64,
        verdict: CheckVerdict,
    ) -> WatchdogAction {
        self.on_verdict_with_meta(now_secs, checked_fingerprint, verdict, None, None)
    }

    /// 소요 시간·Fork 여부 메타데이터와 함께 감수 결과를 반영하고 기록한다.
    pub fn on_verdict_with_meta(
        &mut self,
        now_secs: u64,
        checked_fingerprint: u64,
        verdict: CheckVerdict,
        elapsed_ms: Option<u64>,
        is_forked: Option<bool>,
    ) -> WatchdogAction {
        match verdict {
            CheckVerdict::Ok { reason } => {
                self.is_running = false;
                self.checks_done += 1;
                self.consecutive_failures = 0;
                self.last_checked_at = Some(now_secs);
                self.last_seen_fingerprint = checked_fingerprint;
                self.pending_issue = None;
                self.push_history(CheckLogEntry {
                    at_secs: now_secs,
                    outcome: CheckOutcome::Ok,
                    elapsed_ms,
                    is_forked,
                    message: if reason.is_empty() { "No issues found.".to_string() } else { reason },
                });
                WatchdogAction::Silent
            }
            CheckVerdict::IssueLow { reason } => {
                self.is_running = false;
                self.checks_done += 1;
                self.consecutive_failures = 0;
                self.last_checked_at = Some(now_secs);
                self.last_seen_fingerprint = checked_fingerprint;
                self.pending_issue = None;
                self.push_history(CheckLogEntry {
                    at_secs: now_secs,
                    outcome: CheckOutcome::IssueLow,
                    elapsed_ms,
                    is_forked,
                    message: reason,
                });
                WatchdogAction::Silent
            }
            CheckVerdict::IssueHigh { reason } => {
                self.is_running = false;
                self.checks_done += 1;
                self.consecutive_failures = 0;
                self.last_checked_at = Some(now_secs);
                self.last_seen_fingerprint = checked_fingerprint;
                self.pending_issue = Some(reason.clone());
                self.push_history(CheckLogEntry {
                    at_secs: now_secs,
                    outcome: CheckOutcome::IssueHigh,
                    elapsed_ms,
                    is_forked,
                    message: reason.clone(),
                });
                if self.config.auto_inject_high {
                    WatchdogAction::InjectToOrigin(reason)
                } else {
                    WatchdogAction::NotifyIssue(reason)
                }
            }
            CheckVerdict::Unparseable { raw } => {
                let msg = if raw.is_empty() {
                    "Reviewer returned an empty response.".to_string()
                } else {
                    format!("Reviewer response could not be parsed: {}", raw.chars().take(120).collect::<String>())
                };
                self.on_error(now_secs, msg)
            }
        }
    }

    /// 실행 오류(타임아웃·인증 만료·한도 초과 등)를 반영한다.
    ///
    /// 예산(`checks_done`)과 `last_seen_fingerprint`는 유지하고, 연속 실패 한도에 도달하면 일시정지 후 알린다.
    pub fn on_error(
        &mut self,
        now_secs: u64,
        error: String,
    ) -> WatchdogAction {
        self.is_running = false;
        self.last_checked_at = Some(now_secs);
        self.consecutive_failures += 1;
        self.push_history(CheckLogEntry {
            at_secs: now_secs,
            outcome: CheckOutcome::Error,
            elapsed_ms: None,
            is_forked: None,
            message: error.clone(),
        });
        if self.consecutive_failures >= self.config.max_consecutive_failures {
            self.is_paused = true;
            WatchdogAction::NotifyFailure(error)
        } else {
            WatchdogAction::Silent
        }
    }

    /// 피드백을 작업자 탭에 전달한 직후 새 지문을 기준값으로 흡수해 자기 반응 루프를 막는다.
    pub fn absorb_fingerprint(
        &mut self,
        new_fingerprint: u64,
    ) {
        self.last_seen_fingerprint = new_fingerprint;
        self.pending_issue = None;
    }

    /// 사용자가 대기 중인 지적을 무시/해제했다.
    pub fn dismiss_issue(&mut self) {
        self.pending_issue = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(auto_inject_high: bool) -> WatchdogState {
        WatchdogState::new(
            1,
            Some(2),
            "Claude · Main".to_string(),
            "claude".to_string(),
            None,
            Runtime::Native,
            None,
            "check data leakage".to_string(),
            100,
            WatchdogConfig {
                min_interval_secs: 600,
                max_checks: 3,
                auto_inject_high,
                max_consecutive_failures: 2,
            },
        )
    }

    #[test]
    fn test_triggers_only_when_changed_and_interval_elapsed_and_under_budget() {
        let mut wd = state(false);
        // 변화 없으면 트리거 안 함 (0 토큰)
        assert!(!wd.should_trigger(1000, 100));
        // 변화 있으면 첫 실행 허용
        assert!(wd.should_trigger(1000, 101));
        wd.begin_check();
        assert!(!wd.should_trigger(1001, 102), "already running");
        assert_eq!(wd.on_verdict(1005, 101, CheckVerdict::Ok { reason: "fine".into() }), WatchdogAction::Silent);
        // 간격 미충족
        assert!(!wd.should_trigger(1500, 102));
        // 간격 충족 + 변화 있음
        assert!(wd.should_trigger(1605, 102));
    }

    #[test]
    fn test_consecutive_failures_do_not_burn_budget_and_pause_on_limit() {
        let mut wd = state(false);
        wd.begin_check();
        assert_eq!(wd.on_error(100, "timeout".into()), WatchdogAction::Silent);
        assert_eq!(wd.checks_done, 0);
        assert!(!wd.is_paused);

        wd.begin_check();
        assert_eq!(
            wd.on_verdict(800, 101, CheckVerdict::Unparseable { raw: "rate limit".into() }),
            WatchdogAction::NotifyFailure("Reviewer response could not be parsed: rate limit".into())
        );
        assert_eq!(wd.checks_done, 0);
        assert!(wd.is_paused);
        assert!(!wd.should_trigger(2000, 102));
    }

    #[test]
    fn test_issue_high_respects_default_notify_and_absorb_prevents_feedback_loop() {
        let mut wd = state(false);
        wd.begin_check();
        let action = wd.on_verdict(1000, 101, CheckVerdict::IssueHigh { reason: "leak".into() });
        assert_eq!(action, WatchdogAction::NotifyIssue("leak".into()));
        assert_eq!(wd.pending_issue.as_deref(), Some("leak"));
        // 미승인 지적이 대기 중일 때는 다음 감시가 돌지 않아 덮어쓰지 않는다.
        assert!(!wd.should_trigger(2000, 102));

        // 피드백 주입 후 지문이 102로 바뀌었을 때 흡수하면 다시 트리거되지 않는다.
        wd.absorb_fingerprint(102);
        assert_eq!(wd.pending_issue, None);
        assert!(!wd.should_trigger(2000, 102));
        // 이후 새로운 실제 작업 변화(103)가 생기면 다시 감시할 수 있다.
        assert!(wd.should_trigger(2000, 103));
    }
}
