//! 함께 넘길 것(앞 대화·git diff)과 지난 대상 계정의 기억.
//!
//! 화면과 파일을 모른다. 앱이 이 값을 `another-ai.json`에 읽고 쓴다. 대화 본문은 담지 않는다.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

fn on() -> bool {
    true
}

/// 창을 닫아도 남기는 고르기: 함께 넘길 것 두 가지와 원래 도구별 지난 대상 계정.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharePicks {
    /// 최근 대화를 함께 넘긴다. 기본은 켬이다.
    #[serde(default = "on")]
    pub share_messages: bool,
    /// 커밋하지 않은 변경(git diff)을 함께 넘긴다. 기본은 켬이다.
    #[serde(default = "on")]
    pub share_git_diff: bool,
    /// 원래 도구(`claude`·`codex`·`agy`)별로 마지막에 고른 대상 계정의 키(`scope_key`).
    #[serde(default)]
    pub targets: BTreeMap<String, String>,
}

impl Default for SharePicks {
    fn default() -> Self {
        Self { share_messages: true, share_git_diff: true, targets: BTreeMap::new() }
    }
}

impl SharePicks {
    /// 원래 도구에서 마지막에 고른 대상 계정의 키. 고른 적이 없으면 None이다.
    pub fn target(
        &self,
        origin_provider: &str,
    ) -> Option<&str> {
        self.targets.get(origin_provider).map(String::as_str)
    }

    /// 원래 도구의 대상 계정을 기억한다. 앞서 기억한 것은 바뀐다.
    pub fn remember_target(
        &mut self,
        origin_provider: &str,
        key: &str,
    ) {
        self.targets.insert(origin_provider.to_string(), key.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_checks_default_to_on_even_when_the_file_has_no_such_field() {
        assert!(SharePicks::default().share_messages && SharePicks::default().share_git_diff);
        let empty: SharePicks = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, SharePicks::default());
        let only_diff_off: SharePicks = serde_json::from_str(r#"{"share_git_diff":false}"#).unwrap();
        assert!(only_diff_off.share_messages && !only_diff_off.share_git_diff);
    }

    #[test]
    fn what_was_turned_off_stays_off_after_saving_and_reading() {
        let picks = SharePicks { share_messages: false, share_git_diff: false, ..SharePicks::default() };
        let back: SharePicks = serde_json::from_str(&serde_json::to_string(&picks).unwrap()).unwrap();
        assert!(!back.share_messages && !back.share_git_diff);
    }

    #[test]
    fn the_target_is_remembered_per_origin_tool_and_the_newer_pick_replaces_the_older() {
        let mut picks = SharePicks::default();
        assert_eq!(picks.target("claude"), None);
        picks.remember_target("claude", "agy:a");
        picks.remember_target("agy", "claude:b");
        picks.remember_target("claude", "codex:c");
        assert_eq!(picks.target("claude"), Some("codex:c"));
        assert_eq!(picks.target("agy"), Some("claude:b"));
    }
}
