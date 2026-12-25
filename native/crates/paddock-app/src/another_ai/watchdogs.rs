//! 터미널별 비차단 선제 감시(`WatchdogState`) 컬렉션과 스냅샷 지문(FNV-1a) 계산.
//!
//! 화면을 모른다. `gui` 피처 없이 단위 테스트로 검증하며, `WindowView`와 로컬 MCP 브리지가 함께 읽고 갱신한다.
use std::collections::HashMap;

use paddock_core::another_ai::mcp_bridge::PartnerStatus;
use paddock_core::another_ai::watchdog::WatchdogState;

/// 작업자의 대화 상태와 git diff로부터 결정론적 64비트 지문(FNV-1a)을 계산한다.
///
/// 변화가 없을 때 감시를 건너뛰어 0 토큰을 유지하는 데 쓴다.
pub fn snapshot_fingerprint(
    n_turns: usize,
    last_answer_tail: &str,
    git_diff: &str,
) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = FNV_OFFSET;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    };
    feed(&(n_turns as u64).to_le_bytes());
    feed(&[0xff]);
    feed(last_answer_tail.as_bytes());
    feed(&[0xff]);
    feed(git_diff.as_bytes());
    hash
}

/// 작업자 터미널 번호별 선제 감시 상태 모음.
#[derive(Debug, Default)]
pub struct Watchdogs {
    by_origin: HashMap<u32, WatchdogState>,
}

impl Watchdogs {
    pub fn start(
        &mut self,
        state: WatchdogState,
    ) {
        self.by_origin.insert(state.origin_terminal, state);
    }

    pub fn get(
        &self,
        origin: u32,
    ) -> Option<&WatchdogState> {
        self.by_origin.get(&origin)
    }

    pub fn get_mut(
        &mut self,
        origin: u32,
    ) -> Option<&mut WatchdogState> {
        self.by_origin.get_mut(&origin)
    }

    pub fn stop(
        &mut self,
        origin: u32,
    ) -> Option<WatchdogState> {
        self.by_origin.remove(&origin)
    }

    pub fn ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.by_origin.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    /// MCP `get_partner_status`에 넘길 요약 상태.
    pub fn partner_status(
        &self,
        origin: u32,
    ) -> Option<PartnerStatus> {
        self.by_origin.get(&origin).map(|s| PartnerStatus {
            origin_terminal: s.origin_terminal,
            checks_done: s.checks_done,
            max_checks: s.config.max_checks,
            is_running: s.is_running,
            is_paused: s.is_paused,
            pending_issue: s.pending_issue.clone(),
        })
    }

    /// 터미널 번호가 `old`에서 `new`로 바뀌었을 때 작업자·감수자 참조를 함께 옮긴다.
    pub fn move_terminal(
        &mut self,
        old: u32,
        new: u32,
    ) {
        if let Some(mut state) = self.by_origin.remove(&old) {
            state.origin_terminal = new;
            self.by_origin.insert(new, state);
        }
        for state in self.by_origin.values_mut() {
            if state.reviewer_terminal == Some(old) {
                state.reviewer_terminal = Some(new);
            }
        }
    }

    /// 터미널이 닫혔을 때 작업자 감시는 제거하고, 감수자 탭이 닫혔으면 새 세션 fallback으로 전환한다.
    pub fn forget_terminal(
        &mut self,
        id: u32,
    ) -> bool {
        let mut changed = self.by_origin.remove(&id).is_some();
        for state in self.by_origin.values_mut() {
            if state.reviewer_terminal == Some(id) {
                state.reviewer_terminal = None;
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use paddock_core::agent_account::Runtime;
    use paddock_core::another_ai::watchdog::WatchdogConfig;

    use super::*;

    #[test]
    fn test_watchdogs_lifecycle_move_and_forget() {
        let mut wds = Watchdogs::default();
        wds.start(WatchdogState::new(
            1,
            Some(2),
            "Claude · Main".into(),
            "claude".into(),
            None,
            Runtime::Native,
            None,
            "check".into(),
            10,
            WatchdogConfig::default(),
        ));
        assert_eq!(wds.ids(), vec![1]);
        assert_eq!(wds.partner_status(1).unwrap().max_checks, 5);

        wds.move_terminal(2, 9);
        assert_eq!(wds.get(1).unwrap().reviewer_terminal, Some(9));
        wds.move_terminal(1, 5);
        assert_eq!(wds.ids(), vec![5]);
        assert_eq!(wds.get(5).unwrap().origin_terminal, 5);

        // 감수자 탭이 닫히면 새 세션 fallback(None)으로 바뀌고 감시 자체는 유지된다.
        assert!(wds.forget_terminal(9));
        assert_eq!(wds.get(5).unwrap().reviewer_terminal, None);
        // 작업자 탭이 닫히면 감시가 제거된다.
        assert!(wds.forget_terminal(5));
        assert!(wds.ids().is_empty());
    }

    #[test]
    fn test_snapshot_fingerprint_is_deterministic_and_sensitive_to_changes() {
        let a = snapshot_fingerprint(3, "done", "diff-1");
        let b = snapshot_fingerprint(3, "done", "diff-1");
        let c = snapshot_fingerprint(3, "done", "diff-2");
        assert_eq!(a, b);
        assert_ne!(a, c);
    }
}
