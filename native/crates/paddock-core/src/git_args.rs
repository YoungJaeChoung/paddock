//! 앱이 git에 시키는 일마다의 인자 목록. 셸을 거치지 않는 인자 배열이고, 사용자 파일 이름은 항상 `--` 뒤에 둔다(`-rf` 같은
//! 이름의 파일이 옵션으로 읽히지 않게). 커밋 메시지는 `-m` 뒤 인자 하나로만 넘긴다.
use crate::git_status::{Change, Section};

fn owned(list: &[&str]) -> Vec<String> {
    list.iter().map(|arg| arg.to_string()).collect()
}

/// `prefix` 뒤에 `--`와 경로들을 붙인다. 경로는 항상 `--` 뒤에 온다.
fn with_paths(
    prefix: &[&str],
    paths: &[String],
) -> Vec<String> {
    let mut args = owned(prefix);
    args.push("--".to_string());
    args.extend(paths.iter().cloned());
    args
}

/// 저장소 루트를 묻는다.
pub fn toplevel() -> Vec<String> {
    owned(&["rev-parse", "--show-toplevel"])
}

/// 변경 목록과 브랜치를 한 번에 읽는다. 추적하지 않는 파일은 폴더가 아니라 파일 하나씩 낸다.
pub fn status() -> Vec<String> {
    owned(&["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"])
}

/// 경로들을 스테이징한다.
pub fn stage(paths: &[String]) -> Vec<String> {
    with_paths(&["add"], paths)
}

/// 모든 변경을 스테이징한다.
pub fn stage_all() -> Vec<String> {
    owned(&["add", "-A"])
}

/// 경로들의 스테이징을 푼다. 아직 커밋이 없는 저장소(`has_commit`이 거짓)는 HEAD가 없어 `restore --staged`를 쓸 수 없으므로 `rm --cached`다.
pub fn unstage(
    paths: &[String],
    has_commit: bool,
) -> Vec<String> {
    if has_commit {
        with_paths(&["restore", "--staged"], paths)
    } else {
        with_paths(&["rm", "--cached", "-r", "-q"], paths)
    }
}

/// 모든 스테이징을 푼다.
pub fn unstage_all(has_commit: bool) -> Vec<String> {
    unstage(&[".".to_string()], has_commit)
}

/// 스테이징된 변경을 커밋한다. 메시지는 인자 하나로 넘기므로 `;`·`$(…)`가 그대로 제목이 된다.
pub fn commit(message: &str) -> Vec<String> {
    vec!["commit".to_string(), "-m".to_string(), message.to_string()]
}

/// 작업 폴더의 변경을 버린다. 추적 중인 파일은 index 내용으로 되돌리고(스테이징한 내용은 그대로) 추적하지 않는 파일은 지운다.
pub fn discard(change: &Change) -> Vec<String> {
    let path = [change.path.clone()];
    match change.section {
        Section::Untracked => with_paths(&["clean", "-f", "-q"], &path),
        _ => with_paths(&["restore"], &path),
    }
}

/// 변경 하나의 diff. 스테이징된 쪽은 index와 HEAD를, 아닌 쪽은 작업 폴더와 index를 비교한다. 이름이 바뀐 파일은 이전 경로도 함께 준다.
pub fn diff(change: &Change) -> Vec<String> {
    let mut paths = Vec::new();
    paths.extend(change.orig_path.clone().filter(|_| change.section == Section::Staged));
    paths.push(change.path.clone());
    let head: &[&str] = if change.section == Section::Staged {
        if paths.len() > 1 { &["--cached", "-M"] } else { &["--cached"] }
    } else {
        &[]
    };
    let mut prefix = vec!["diff", "--no-color", "--no-ext-diff"];
    prefix.extend(head);
    with_paths(&prefix, &paths)
}

/// 로컬 가지 이름을 최근 커밋 순으로 한 줄에 하나씩 낸다.
pub fn branches() -> Vec<String> {
    owned(&["for-each-ref", "--sort=-committerdate", "--format=%(refname:short)", "refs/heads"])
}

/// 원격 이름을 한 줄에 하나씩 낸다.
pub fn remotes() -> Vec<String> {
    owned(&["remote"])
}

/// 넣어 둔 변경(stash)을 한 줄에 하나씩 낸다. 줄 수가 개수다.
pub fn stash_list() -> Vec<String> {
    owned(&["stash", "list", "--format=%gd"])
}

/// 가지 `name`으로 전환한다. 뒤의 `--`는 이름이 파일 경로로 읽히지 않게 한다.
pub fn checkout(name: &str) -> Vec<String> {
    vec!["checkout".to_string(), "-q".to_string(), name.to_string(), "--".to_string()]
}

/// 지금 커밋에서 새 가지 `name`을 만들고 전환한다. 이름은 `git_branch::branch_name_problem`으로 먼저 검사한다.
pub fn create_branch(name: &str) -> Vec<String> {
    vec!["checkout".to_string(), "-q".to_string(), "-b".to_string(), name.to_string()]
}

/// 원격의 새 커밋을 받아 온다(작업 폴더는 그대로).
pub fn fetch() -> Vec<String> {
    owned(&["fetch"])
}

/// 추적 가지의 새 커밋을 받아 지금 가지에 합친다.
pub fn pull() -> Vec<String> {
    owned(&["pull"])
}

/// 지금 가지를 밀어 올린다. `set_upstream`이 (원격, 가지)면 추적 가지를 함께 정한다(`--set-upstream`).
pub fn push(set_upstream: Option<(&str, &str)>) -> Vec<String> {
    match set_upstream {
        Some((remote, branch)) => {
            vec!["push".to_string(), "--set-upstream".to_string(), remote.to_string(), branch.to_string()]
        }
        None => owned(&["push"]),
    }
}

/// 작업 폴더와 스테이징의 변경을 넣어 둔다(추적하지 않는 새 파일은 그대로 둔다).
pub fn stash_push() -> Vec<String> {
    owned(&["stash", "push"])
}

/// 가장 최근에 넣어 둔 변경을 꺼내 작업 폴더에 되살린다.
pub fn stash_pop() -> Vec<String> {
    owned(&["stash", "pop"])
}

/// 최근 커밋 `n_commits`개: 줄임 해시·제목·작성자·커밋 시각(유닉스 초)을 0x1f로 나누고 커밋끼리는 NUL로 나눈다.
pub fn log(n_commits: usize) -> Vec<String> {
    vec!["log".to_string(), "-z".to_string(), format!("-n{n_commits}"), "--format=%h%x1f%s%x1f%an%x1f%ct".to_string()]
}

/// 커밋 하나의 변경 전체. 병합 커밋은 첫 부모와 비교하고, 이름이 바뀐 파일을 알아본다. 뒤의 `--`는 해시가 경로로 읽히지 않게 한다.
pub fn show_commit(hash: &str) -> Vec<String> {
    let mut args = owned(&["show", "--format=", "--no-color", "--no-ext-diff", "-M", "-m", "--first-parent"]);
    args.push(hash.to_string());
    args.push("--".to_string());
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(
        path: &str,
        section: Section,
    ) -> Change {
        Change { path: path.into(), orig_path: None, index: '.', worktree: 'M', section }
    }

    fn after_dashes(args: &[String]) -> Vec<&str> {
        let at = args.iter().position(|arg| arg == "--").expect("a -- separator");
        args[at + 1..].iter().map(String::as_str).collect()
    }

    #[test]
    fn test_c_t_injection_paths_follow_double_dash() {
        let evil = vec!["-rf".to_string(), "--force".to_string(), "-n".to_string()];
        for args in [stage(&evil), unstage(&evil, true), unstage(&evil, false)] {
            assert_eq!(after_dashes(&args), ["-rf", "--force", "-n"], "{args:?}");
            assert!(args[..args.iter().position(|arg| arg == "--").unwrap()].iter().all(|arg| !arg.starts_with("-rf")));
        }
        for section in [Section::Changes, Section::Untracked, Section::Staged] {
            let args = if section == Section::Staged {
                diff(&change("-rf", section))
            } else {
                discard(&change("-rf", section))
            };
            assert_eq!(after_dashes(&args), ["-rf"], "{args:?}");
        }
    }

    #[test]
    fn test_c_d53_commit_message_is_one_argument_after_dash_m() {
        assert_eq!(commit("first; $(x) `y` \"z\""), ["commit", "-m", "first; $(x) `y` \"z\""]);
        assert_eq!(commit("-n"), ["commit", "-m", "-n"], "a message that looks like an option stays the value of -m");
    }

    #[test]
    fn test_c_d53_stage_unstage_and_all_variants() {
        let one = vec!["a b.txt".to_string()];
        assert_eq!(stage(&one), ["add", "--", "a b.txt"]);
        assert_eq!(stage_all(), ["add", "-A"]);
        assert_eq!(unstage(&one, true), ["restore", "--staged", "--", "a b.txt"]);
        assert_eq!(unstage(&one, false), ["rm", "--cached", "-r", "-q", "--", "a b.txt"]);
        assert_eq!(unstage_all(true), ["restore", "--staged", "--", "."]);
        assert_eq!(unstage_all(false), ["rm", "--cached", "-r", "-q", "--", "."]);
    }

    #[test]
    fn test_c_d53_discard_restores_tracked_files_and_cleans_untracked_ones() {
        assert_eq!(discard(&change("a.rs", Section::Changes)), ["restore", "--", "a.rs"]);
        assert_eq!(discard(&change("n.txt", Section::Untracked)), ["clean", "-f", "-q", "--", "n.txt"]);
    }

    #[test]
    fn test_branch_and_sync_commands_keep_names_as_single_arguments() {
        assert_eq!(checkout("feature/x"), ["checkout", "-q", "feature/x", "--"]);
        assert_eq!(create_branch("feature/새 일"), ["checkout", "-q", "-b", "feature/새 일"]);
        assert_eq!(push(None), ["push"]);
        assert_eq!(push(Some(("origin", "main"))), ["push", "--set-upstream", "origin", "main"]);
        assert_eq!(pull(), ["pull"]);
        assert_eq!(fetch(), ["fetch"]);
        assert_eq!(stash_push(), ["stash", "push"]);
        assert_eq!(stash_pop(), ["stash", "pop"]);
    }

    #[test]
    fn test_history_commands_limit_the_count_and_end_the_hash_with_double_dash() {
        assert_eq!(log(50), ["log", "-z", "-n50", "--format=%h%x1f%s%x1f%an%x1f%ct"]);
        let show = show_commit("abc1234");
        assert_eq!(show.last().map(String::as_str), Some("--"));
        assert_eq!(show[show.len() - 2], "abc1234");
    }

    #[test]
    fn test_c_d53_diff_compares_the_index_with_head_for_staged_rows_and_includes_the_old_name_of_a_rename() {
        assert_eq!(diff(&change("a.rs", Section::Changes)), ["diff", "--no-color", "--no-ext-diff", "--", "a.rs"]);
        assert_eq!(
            diff(&change("a.rs", Section::Staged)),
            ["diff", "--no-color", "--no-ext-diff", "--cached", "--", "a.rs"]
        );
        let renamed = Change { orig_path: Some("old.rs".into()), ..change("new.rs", Section::Staged) };
        assert_eq!(diff(&renamed), ["diff", "--no-color", "--no-ext-diff", "--cached", "-M", "--", "old.rs", "new.rs"]);
    }
}
