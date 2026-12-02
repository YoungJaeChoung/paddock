//! 원격과 주고받기(fetch·pull·push) 규칙: push 방식 고르기, 앞섬·뒤처짐 글자, 실패 문구 고르기, 자격 증명 실패 알아보기, 자동 fetch 시점.
//!
//! git을 부르는 일은 앱이 하고, 여기서는 status·원격 목록·출력 글자만 받아 판정한다.
use std::time::{Duration, Instant};

use crate::git_status::Status;

/// 자동 fetch.
pub mod auto_fetch {
    use std::time::Duration;

    /// 자동 fetch 간격(3분, 기존 앱의 `git.autofetchPeriod` 기본값과 같다).
    pub const INTERVAL: Duration = Duration::from_secs(180);
}

/// push를 어떻게 할지.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushPlan {
    /// 추적 가지가 있어 그대로 `git push`.
    Upstream,
    /// 추적 가지가 없어 `git push --set-upstream <remote> <branch>`로 정하며 올린다.
    SetUpstream { remote: String, branch: String },
    /// 원격이 하나도 없어 올릴 곳이 없다.
    NoRemote,
    /// 분리된 HEAD라 올릴 가지가 없다.
    NoBranch,
}

/// status와 원격 목록으로 push 방식을 고른다. 추적 가지가 없으면 `origin`을, 없으면 첫 원격을 쓴다.
///
/// Examples
/// --------
/// | 가지   | 추적 가지     | 원격               | 결과                              |
/// |--------|---------------|--------------------|-----------------------------------|
/// | main   | origin/main   | origin             | `Upstream`                        |
/// | main   | 없음          | upstream, origin   | `SetUpstream(origin, main)`       |
/// | main   | 없음          | fork               | `SetUpstream(fork, main)`         |
/// | main   | 없음          | 없음               | `NoRemote`                        |
/// | 분리됨 | -             | origin             | `NoBranch`                        |
pub fn push_plan(
    status: &Status,
    remotes: &[String],
) -> PushPlan {
    let remote = remotes.iter().find(|remote| *remote == "origin").or(remotes.first());
    match (&status.branch, &status.upstream, remote) {
        (None, _, _) => PushPlan::NoBranch,
        (Some(_), Some(_), _) => PushPlan::Upstream,
        (Some(branch), None, Some(remote)) => PushPlan::SetUpstream { remote: remote.clone(), branch: branch.clone() },
        (Some(_), None, None) => PushPlan::NoRemote,
    }
}

/// 앞섬·뒤처짐 표시 글자: 뒤처짐(받을 것) `↓`, 앞섬(올릴 것) `↑`. 둘 다 0이면 빈 글자다.
///
/// Examples
/// --------
/// | 앞섬 | 뒤처짐 | 결과      |
/// |------|--------|-----------|
/// | 0    | 0      | ``        |
/// | 2    | 0      | `2↑`      |
/// | 0    | 3      | `3↓`      |
/// | 2    | 3      | `3↓ 2↑`   |
pub fn sync_label(
    n_ahead: usize,
    n_behind: usize,
) -> String {
    let behind = (n_behind > 0).then(|| format!("{n_behind}\u{2193}"));
    let ahead = (n_ahead > 0).then(|| format!("{n_ahead}\u{2191}"));
    [behind, ahead].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

/// 원격과 주고받다 실패한 출력이 자격 증명(사용자 이름·비밀번호·SSH 키 암호)을 물으려다 막힌 것인지.
/// 앱은 묻기 창을 띄우지 않고(`GIT_TERMINAL_PROMPT=0`, 표준 입력 닫힘) 실패시키므로, 이때는 터미널에서 실행하라고 안내한다.
pub fn needs_credentials(stderr: &str) -> bool {
    let lower = stderr.to_lowercase();
    [
        "terminal prompts disabled",
        "could not read username",
        "could not read password",
        "authentication failed",
        "permission denied (publickey",
        "host key verification failed",
        "read_passphrase",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// 원격 일 실패 때 보일 한 줄. 원격 출력은 `To <주소>`·`hint:` 같은 줄이 앞에 오므로, 첫 `fatal:`·`error:` 줄을 고르고
/// (머리는 뗀다) 없으면 `hint:`가 아닌 첫 줄, 그것도 없으면 `git failed`다.
///
/// Examples
/// --------
/// | 출력                                                                    | 결과                                       |
/// |-------------------------------------------------------------------------|--------------------------------------------|
/// | `To github.com:a/b.git\n ! [rejected] main\nerror: failed to push`     | `failed to push`                           |
/// | `fatal: 'origin' does not appear to be a git repository`                | `'origin' does not appear to be a git …`   |
/// | `hint: x\nsomething odd`                                               | `something odd`                            |
pub fn network_error_line(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    let marked = lines
        .iter()
        .find_map(|line| line.strip_prefix("fatal: ").or_else(|| line.strip_prefix("error: ")))
        .map(str::to_string);
    let plain = lines.iter().find(|line| !line.starts_with("hint:")).map(|line| line.to_string());
    marked.or(plain).unwrap_or_else(|| "git failed".to_string())
}

/// 충돌로 멈춘 일(pull·stash pop·전환)의 안내. git은 충돌을 표준 출력의 `CONFLICT (…): Merge conflict in <경로>` 줄로 알리므로
/// 표준 오류만 보면 이유가 비어 보인다. 충돌 줄이 없으면 None이다.
///
/// Examples
/// --------
/// | 표준 출력                                                                 | 결과                                  |
/// |---------------------------------------------------------------------------|---------------------------------------|
/// | `Auto-merging a.txt\nCONFLICT (content): Merge conflict in a.txt`        | `Conflicts in a.txt`                  |
/// | 충돌 줄 셋(a.txt, b.txt, c.txt)                                           | `Conflicts in a.txt and 2 more files` |
/// | `CONFLICT (modify/delete): x deleted in HEAD and modified in …`           | `Conflicts in 1 file`                 |
/// | `Already up to date.`                                                    | None                                  |
pub fn conflict_summary(stdout: &str) -> Option<String> {
    let conflicts: Vec<&str> = stdout.lines().map(str::trim).filter(|line| line.starts_with("CONFLICT")).collect();
    let first_path = conflicts.first().and_then(|line| line.split_once("Merge conflict in ")).map(|(_, path)| path);
    let n_more = conflicts.len().saturating_sub(1);
    match (conflicts.len(), first_path) {
        (0, _) => None,
        (_, Some(path)) if n_more == 0 => Some(format!("Conflicts in {path}")),
        (_, Some(path)) => {
            Some(format!("Conflicts in {path} and {n_more} more file{}", if n_more == 1 { "" } else { "s" }))
        }
        (n_conflicts, None) => {
            Some(format!("Conflicts in {n_conflicts} file{}", if n_conflicts == 1 { "" } else { "s" }))
        }
    }
}

/// 자동 fetch를 지금 할 때인지: 켜져 있고, 원격이 있고, 다른 원격 일이 진행 중이지 않으며, 지난 fetch(없으면 바로)에서 간격이 지났다.
///
/// Examples
/// --------
/// | 켬 | 원격 | 진행 중 | 지난 fetch     | 결과   |
/// |----|------|---------|----------------|--------|
/// | 예 | 있음 | 아니오  | 없음           | 참     |
/// | 예 | 있음 | 아니오  | 3분 전         | 참     |
/// | 예 | 있음 | 아니오  | 1분 전         | 거짓   |
/// | 아니오 | 있음 | 아니오 | 없음         | 거짓   |
/// | 예 | 없음 | 아니오  | 없음           | 거짓   |
/// | 예 | 있음 | 예      | 없음           | 거짓   |
pub fn is_fetch_due(
    enabled: bool,
    has_remote: bool,
    busy: bool,
    last_fetch: Option<Instant>,
    now: Instant,
) -> bool {
    let waited: Option<Duration> = last_fetch.map(|at| now.saturating_duration_since(at));
    enabled && has_remote && !busy && waited.is_none_or(|waited| waited >= auto_fetch::INTERVAL)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(
        branch: Option<&str>,
        upstream: Option<&str>,
    ) -> Status {
        Status {
            branch: branch.map(str::to_string),
            detached: branch.is_none(),
            upstream: upstream.map(str::to_string),
            ..Status::default()
        }
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn test_push_sets_the_upstream_only_when_there_is_none_and_prefers_origin() {
        assert_eq!(push_plan(&status(Some("main"), Some("origin/main")), &names(&["origin"])), PushPlan::Upstream);
        assert_eq!(
            push_plan(&status(Some("main"), None), &names(&["upstream", "origin"])),
            PushPlan::SetUpstream { remote: "origin".into(), branch: "main".into() }
        );
        assert_eq!(
            push_plan(&status(Some("main"), None), &names(&["fork"])),
            PushPlan::SetUpstream { remote: "fork".into(), branch: "main".into() }
        );
        assert_eq!(push_plan(&status(Some("main"), None), &[]), PushPlan::NoRemote);
        assert_eq!(push_plan(&status(None, None), &names(&["origin"])), PushPlan::NoBranch);
    }

    #[test]
    fn test_the_sync_label_shows_only_nonzero_counts_behind_first() {
        assert_eq!(sync_label(0, 0), "");
        assert_eq!(sync_label(2, 0), "2\u{2191}");
        assert_eq!(sync_label(0, 3), "3\u{2193}");
        assert_eq!(sync_label(2, 3), "3\u{2193} 2\u{2191}");
    }

    #[test]
    fn test_credential_failures_are_recognized_and_other_failures_are_not() {
        assert!(needs_credentials(
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled"
        ));
        assert!(needs_credentials("git@github.com: Permission denied (publickey).\nfatal: Could not read from remote"));
        assert!(needs_credentials("remote: Invalid username or password.\nfatal: Authentication failed for 'x'"));
        assert!(!needs_credentials("error: failed to push some refs to 'x'"));
        assert!(!needs_credentials("fatal: 'origin' does not appear to be a git repository"));
    }

    #[test]
    fn test_the_network_failure_line_skips_the_to_and_hint_lines() {
        let rejected = "To github.com:a/b.git\n ! [rejected]        main -> main (fetch first)\nerror: failed to push some refs to 'github.com:a/b.git'\nhint: Updates were rejected";
        assert_eq!(network_error_line(rejected), "failed to push some refs to 'github.com:a/b.git'");
        assert_eq!(
            network_error_line(
                "fatal: 'origin' does not appear to be a git repository\nfatal: Could not read from remote repository."
            ),
            "'origin' does not appear to be a git repository"
        );
        assert_eq!(network_error_line("hint: x\nsomething odd"), "something odd");
        assert_eq!(network_error_line(""), "git failed");
    }

    #[test]
    fn test_conflicts_reported_on_standard_output_become_the_failure_line() {
        assert_eq!(
            conflict_summary("Auto-merging a.txt\nCONFLICT (content): Merge conflict in a.txt\n").as_deref(),
            Some("Conflicts in a.txt")
        );
        let three = "CONFLICT (content): Merge conflict in a.txt\nCONFLICT (content): Merge conflict in b.txt\nCONFLICT (content): Merge conflict in c.txt";
        assert_eq!(conflict_summary(three).as_deref(), Some("Conflicts in a.txt and 2 more files"));
        assert_eq!(
            conflict_summary("CONFLICT (modify/delete): x deleted in HEAD and modified in stash").as_deref(),
            Some("Conflicts in 1 file")
        );
        assert_eq!(conflict_summary("Already up to date.\n"), None);
    }

    #[test]
    fn test_auto_fetch_waits_for_the_interval_and_needs_a_remote_and_the_setting() {
        let now = Instant::now() + Duration::from_secs(1000);
        let long_ago = Some(now - auto_fetch::INTERVAL);
        let recently = Some(now - Duration::from_secs(60));
        assert!(is_fetch_due(true, true, false, None, now));
        assert!(is_fetch_due(true, true, false, long_ago, now));
        assert!(!is_fetch_due(true, true, false, recently, now));
        assert!(!is_fetch_due(false, true, false, None, now));
        assert!(!is_fetch_due(true, false, false, None, now));
        assert!(!is_fetch_due(true, true, true, None, now));
    }
}
