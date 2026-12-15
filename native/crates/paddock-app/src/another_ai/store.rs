//! 함께 넘길 것과 지난 대상 계정의 기억 파일 읽기·쓰기.
//!
//! `<native_dir>/another-ai.json`에는 체크 둘과 원래 도구별 지난 대상 계정 키만 둔다. 대화 본문·계정 메일은 쓰지 않는다.
//! 파일이 없거나 깨져도 읽기는 실패하지 않고 기본값을 돌려준다(창은 늘 열려야 한다).
use std::io;
use std::path::PathBuf;

use paddock_core::another_ai::share_picks::SharePicks;
use paddock_protocol::daemon_info::{ensure_private_dir, native_dir, write_private_file};

/// 설정 파일이 든 폴더 하나. 운영에서는 `native_dir()`이고, 시험은 임시 폴더를 직접 넘긴다.
#[derive(Clone, Debug)]
pub struct AnotherAiStore {
    dir: PathBuf,
}

impl AnotherAiStore {
    /// 앱의 `native_dir()`에 두는 저장소.
    pub fn in_native_dir() -> Self {
        Self { dir: native_dir() }
    }

    /// `dir` 아래에 두는 저장소(시험용으로 임시 폴더를 넘긴다).
    pub fn at(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn share_picks_path(&self) -> PathBuf {
        self.dir.join("another-ai.json")
    }

    /// 함께 넘길 것과 지난 대상 계정. 파일이 없거나 깨졌으면 체크 둘이 켜진 기본값이다.
    pub fn load_share_picks(&self) -> SharePicks {
        std::fs::read_to_string(self.share_picks_path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// 함께 넘길 것과 지난 대상 계정을 저장한다. 임시 파일에 다 쓴 뒤 바꿔치워 쓰는 도중 앱이 죽어도 이전 파일이 남는다.
    pub fn save_share_picks(
        &self,
        picks: &SharePicks,
    ) -> io::Result<()> {
        ensure_private_dir(&self.dir)?;
        write_private_file(&self.share_picks_path(), serde_json::to_string_pretty(picks)?.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_share_picks_default_to_on_and_what_was_turned_off_is_read_back_off() {
        let dir = tempfile::tempdir().unwrap();
        let store = AnotherAiStore::at(dir.path().join("native"));
        assert_eq!(store.load_share_picks(), SharePicks::default());
        assert!(store.load_share_picks().share_messages && store.load_share_picks().share_git_diff);
        let mut picks = SharePicks { share_git_diff: false, ..SharePicks::default() };
        picks.remember_target("claude", "agy:a");
        store.save_share_picks(&picks).unwrap();
        let back = store.load_share_picks();
        assert!(back.share_messages && !back.share_git_diff);
        assert_eq!(back.target("claude"), Some("agy:a"));
        std::fs::write(dir.path().join("native").join("another-ai.json"), "{broken").unwrap();
        assert_eq!(store.load_share_picks(), SharePicks::default());
        // 파일에는 대화 본문이 없고 고르기 값만 있다.
        store.save_share_picks(&picks).unwrap();
        let text = std::fs::read_to_string(dir.path().join("native").join("another-ai.json")).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut keys: Vec<&str> = value.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["share_git_diff", "share_messages", "targets"]);
    }
}
