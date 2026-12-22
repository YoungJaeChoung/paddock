//! 창에 쓸 자료 읽기: 대화 기록 파일 끝부분, `git diff`.
//!
//! 창을 연 때와 대상 터미널의 답을 확인할 때에만 읽는다. 그 전에는 아무것도 읽지 않는다. 읽는 범위는 둘뿐이다: 터미널의
//! 대화 기록 파일 하나의 끝 2 MiB(차례 목록용), 그 작업 폴더의 `git diff HEAD`.
//! 읽은 글은 메모리에만 두고 로그·파일에 남기지 않는다(로그에는 개수도 적지 않는다). 파일·프로세스를 읽으므로 작업 스레드에서만 부른다.
//!
//! 기록 파일의 위치는 부르는 쪽이 `read::turns_source_of`로 찾아 이 앱이 읽는 경로로 넘긴다.
//! 작업 폴더는 이 앱이 아는 표기 그대로 넘긴다: Windows 앱에서 WSL 폴더는 `\wsl.localhost<배포판>…`이고 git은 그 배포판 안에서 돈다.
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use paddock_core::another_ai::agy_turns::agy_turns;
use paddock_core::another_ai::codex_turns::codex_turns;
use paddock_core::another_ai::rules::ShareRules;
use paddock_core::another_ai::turns::{Turn, claude_turns};
use paddock_core::another_ai::views::{handover_messages, opinion_of};
use paddock_core::git_paths::target_of;

use super::dialog_model::TurnsRead;
use crate::git::runner::{self, TIME_LIMIT};

/// 차례 목록을 뽑으려고 기록 파일에서 읽는 끝부분의 바이트 수. 답은 자르지 않으므로 넉넉히 읽는다.
const N_BYTES_TURNS_TAIL: u64 = 2 * 1024 * 1024;
/// `git status`에서 뽑아 붙일 추적 안 된(untracked) 새 파일 목록 상한.
const N_MAX_UNTRACKED: usize = 50;

/// 차례 목록을 읽을 기록 파일. 도구마다 기록 모양이 달라 어느 해석기로 읽을지도 함께 정한다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnsSource {
    /// Claude 대화 기록(JSONL).
    Claude(PathBuf),
    /// Antigravity가 대화마다 남기는 평문 기록.
    Agy(PathBuf),
    /// Codex의 세션 기록(`rollout-*.jsonl`).
    Codex(PathBuf),
}

impl TurnsSource {
    /// 이 컴퓨터에서 기록 파일이 놓인 경로.
    pub fn path(&self) -> &Path {
        match self {
            Self::Claude(path) | Self::Agy(path) | Self::Codex(path) => path,
        }
    }
}

/// `git diff HEAD`와 `git status`의 추적 안 된 파일·브랜치 정보.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitDiff {
    /// 보내는 글에 넣을 글. `N_CHARS_DIFF`를 넘으면 잘렸다는 줄이 끝에 붙는다.
    pub text: String,
    /// 바뀐 파일 + 추적 안 된 새 파일 수(자르기 전 기준). 창의 `git diff (N files)`다.
    pub n_files: usize,
}

/// 기록 파일 끝에서 차례 목록을 뽑는다. 파일을 못 열면 None이다.
pub fn read_turns(source: &TurnsSource) -> Option<Vec<Turn>> {
    let (path, parse): (&Path, fn(&str) -> Vec<Turn>) = match source {
        TurnsSource::Claude(path) => (path, claude_turns),
        TurnsSource::Agy(path) => (path, agy_turns),
        TurnsSource::Codex(path) => (path, codex_turns),
    };
    read_tail(path, N_BYTES_TURNS_TAIL).map(|tail| parse(&tail))
}

/// 차례 목록에서 창이 쓰는 것을 뽑는다: 의견을 물을 답, 일 넘기기에 넘길 최근 대화, 원본 기록 파일 경로.
pub fn turns_read_of(
    turns: &[Turn],
    transcript_path: Option<String>,
) -> TurnsRead {
    TurnsRead { opinion: opinion_of(turns), conversation: handover_messages(turns), transcript_path }
}

/// 파일의 끝 `n_bytes`바이트를 글로 읽는다. 시작이 글자 중간에서 잘려도 깨진 글자로 바꿔 읽는다(잘린 첫 줄은 해석기가 버린다).
fn read_tail(
    path: &Path,
    n_bytes: u64,
) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(n_bytes))).ok()?;
    let mut bytes = Vec::new();
    file.take(n_bytes).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// `git status --porcelain=v1 -b` 출력에서 현재 브랜치 이름과 추적 안 된 새 파일 목록을 뽑는다.
fn parse_status_summary(status: &str) -> (Option<String>, Vec<String>) {
    let mut branch = None;
    let mut untracked = Vec::new();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            let name = rest.split("...").next().unwrap_or(rest).trim();
            if !name.is_empty() && !name.starts_with("No commits yet") {
                branch = Some(name.to_string());
            }
        } else if let Some(path) = line.strip_prefix("?? ") {
            let path = path.trim();
            if !path.is_empty() {
                untracked.push(path.to_string());
            }
        }
    }
    (branch, untracked)
}

/// `folder`의 `git diff HEAD`와 `git status` 요약(브랜치·추적 안 된 새 파일)을 읽는다.
/// git이 실패하면(저장소 아님·첫 커밋 전·시간 초과) None이다.
pub fn read_git_diff(folder: &str) -> Option<GitDiff> {
    let diff_args = ["diff", "--no-color", "--no-ext-diff", "HEAD"].map(String::from);
    let stdout = run_git(folder, &diff_args)?;
    let full = String::from_utf8_lossy(&stdout);
    let n_diff_files = full.lines().filter(|line| line.starts_with("diff --git ")).count();
    let status_args = ["status", "--porcelain=v1", "-b", "--untracked-files=normal"].map(String::from);
    let (branch, untracked) = run_git(folder, &status_args)
        .map(|out| parse_status_summary(&String::from_utf8_lossy(&out)))
        .unwrap_or((None, Vec::new()));
    let n_files = n_diff_files + untracked.len();
    if n_files == 0 {
        return Some(GitDiff { n_files: 0, text: String::new() });
    }
    let mut sections: Vec<String> = Vec::new();
    if let Some(branch) = branch {
        sections.push(format!("# Branch: {branch}"));
    }
    if !untracked.is_empty() {
        let mut lines = vec!["# Untracked files (not in git diff):".to_string()];
        for path in untracked.iter().take(N_MAX_UNTRACKED) {
            lines.push(format!("- {path}"));
        }
        if untracked.len() > N_MAX_UNTRACKED {
            lines.push(format!("- ... and {} more", untracked.len() - N_MAX_UNTRACKED));
        }
        sections.push(lines.join("\n"));
    }
    if !full.trim().is_empty() {
        sections.push(full.into_owned());
    }
    Some(GitDiff { n_files, text: clip_diff(&sections.join("\n\n")) })
}

/// git을 실행해 성공했을 때의 표준 출력. 실패는 None이다.
fn run_git(
    folder: &str,
    args: &[String],
) -> Option<Vec<u8>> {
    let output = runner::run(&target_of(folder), folder, args, Some(TIME_LIMIT)).ok()?;
    (output.code == Some(0)).then_some(output.stdout)
}

/// diff 글을 `N_CHARS_DIFF`자로 자르고, 잘랐으면 그 사실을 끝에 적는다.
///
/// Examples
/// --------
/// | 글자 수               | 결과                                |
/// |-----------------------|-------------------------------------|
/// | 상한 이하             | 그대로                              |
/// | 상한 초과             | 앞 상한만큼 + 잘렸다는 줄           |
fn clip_diff(diff: &str) -> String {
    match diff.char_indices().nth(ShareRules::N_CHARS_DIFF) {
        Some((cut, _)) => {
            format!("{}\n[diff cut: only the first {} characters are shown]", &diff[..cut], ShareRules::N_CHARS_DIFF)
        }
        None => diff.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use paddock_core::another_ai::transcript::{Message, Speaker};

    use super::*;
    use crate::git::status::test_repo::{TestRepo, git_in};
    use crate::test_support::TempHome;

    fn user_line(text: &str) -> String {
        serde_json::json!({"type": "user", "message": {"role": "user", "content": text}}).to_string()
    }

    fn assistant_line(text: &str) -> String {
        serde_json::json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}})
            .to_string()
    }

    /// 턴이 끝난 AI 글 줄(`stop_reason`이 `end_turn`).
    fn ended_line(text: &str) -> String {
        serde_json::json!({"type": "assistant", "message": {"role": "assistant", "stop_reason": "end_turn",
            "content": [{"type": "text", "text": text}]}})
        .to_string()
    }

    #[test]
    fn test_the_turns_are_read_whole_from_either_kind_of_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let long_answer = "답".repeat(5_000);
        let claude = dir.path().join("claude.jsonl");
        std::fs::write(&claude, [user_line("q"), ended_line(&long_answer)].join("\n")).unwrap();
        let turns = read_turns(&TurnsSource::Claude(claude)).unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(
            (turns[0].human.as_str(), turns[0].answer.as_ref().map(|answer| answer.chars().count())),
            ("q", Some(5_000))
        );
        let agy = dir.path().join("agy.jsonl");
        let lines = [
            serde_json::json!({"type": "USER_INPUT", "content": "<USER_REQUEST>\nq2\n</USER_REQUEST>"}).to_string(),
            serde_json::json!({"type": "PLANNER_RESPONSE", "status": "DONE", "content": long_answer}).to_string(),
        ];
        std::fs::write(&agy, lines.join("\n")).unwrap();
        let turns = read_turns(&TurnsSource::Agy(agy)).unwrap();
        assert_eq!(
            (turns[0].human.as_str(), turns[0].answer.as_ref().map(|answer| answer.chars().count())),
            ("q2", Some(5_000))
        );
        let codex = dir.path().join("codex.jsonl");
        let codex_lines = [
            serde_json::json!({"type": "event_msg", "payload": {"type": "user_message", "message": "q3"}}).to_string(),
            serde_json::json!({"type": "event_msg", "payload": {"type": "agent_message", "message": long_answer}})
                .to_string(),
        ];
        std::fs::write(&codex, codex_lines.join("\n")).unwrap();
        let turns = read_turns(&TurnsSource::Codex(codex)).unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(
            (turns[0].human.as_str(), turns[0].answer.as_ref().map(|answer| answer.chars().count())),
            ("q3", Some(5_000))
        );
        // 파일이 없으면 읽지 못한 것이다(빈 목록과 다르다).
        assert_eq!(read_turns(&TurnsSource::Claude(dir.path().join("missing.jsonl"))), None);
    }

    #[test]
    fn test_only_the_end_of_a_huge_transcript_is_read_and_a_cut_first_line_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let padding = "가".repeat(3_000);
        let mut lines = vec![user_line("EARLIEST")];
        for number in 0..900 {
            lines.push(assistant_line(&format!("filler-{number} {padding}")));
        }
        lines.push(user_line("last question"));
        lines.push(ended_line("last answer"));
        std::fs::write(&path, lines.join("\n")).unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > 2 * N_BYTES_TURNS_TAIL);
        let turns = read_turns(&TurnsSource::Claude(path)).unwrap();
        assert_eq!(turns, [Turn { human: "last question".into(), answer: Some("last answer".into()) }]);
    }

    #[test]
    fn test_the_window_values_come_from_the_turns() {
        let turns = vec![
            Turn { human: "q1".into(), answer: Some("a1".into()) },
            Turn { human: "q2".into(), answer: Some("a2".into()) },
            Turn { human: "q3".into(), answer: None },
        ];
        let read = turns_read_of(&turns, Some("/tmp/s.jsonl".to_string()));
        // 마지막 차례가 끝나지 않았으면 의견은 없고 일 넘기기의 대화만 있다.
        assert_eq!(read.opinion, None);
        assert_eq!(read.transcript_path.as_deref(), Some("/tmp/s.jsonl"));
        let opinion = turns_read_of(&turns[..2], None).opinion.unwrap();
        assert_eq!((opinion.question.as_str(), opinion.answer.as_str()), ("q2", "a2"));
        assert_eq!(
            opinion.earlier,
            [
                Message { speaker: Speaker::User, text: "q1".into() },
                Message { speaker: Speaker::Assistant, text: "a1".into() }
            ]
        );
        assert_eq!(read.conversation.len(), 5, "the unfinished last question goes too");
        assert_eq!(turns_read_of(&[], None), TurnsRead::default());
    }

    #[test]
    fn test_git_diff_comes_from_the_working_folder() {
        let _home = TempHome::new();
        let repo = TestRepo::new();
        repo.write("a.txt", "one\n");
        repo.commit_all();
        repo.write("a.txt", "one\nchanged\n");
        repo.write("untracked.txt", "new\n");
        let diff = read_git_diff(&repo.root()).expect("diff");
        assert_eq!(diff.n_files, 2);
        assert!(diff.text.contains("# Branch:"), "{}", diff.text);
        assert!(diff.text.contains("- untracked.txt"), "{}", diff.text);
        assert!(diff.text.contains("+changed"));
    }

    #[test]
    fn test_a_folder_that_is_not_a_repository_or_has_no_commit_gives_none() {
        let _home = TempHome::new();
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(read_git_diff(&plain.path().to_string_lossy()), None);
        let repo = TestRepo::new();
        repo.write("a.txt", "x\n");
        git_in(repo.path(), &["add", "-A"]);
        assert!(read_git_diff(&repo.root()).is_none(), "HEAD does not exist yet");
    }

    #[test]
    fn test_a_huge_diff_is_cut_but_still_counts_its_files() {
        let _home = TempHome::new();
        let repo = TestRepo::new();
        repo.write("big.txt", "start\n");
        repo.write("small.txt", "s\n");
        repo.commit_all();
        repo.write("big.txt", &"line of text\n".repeat(5_000));
        repo.write("small.txt", "t\n");
        let diff = read_git_diff(&repo.root()).expect("diff");
        assert_eq!(diff.n_files, 2);
        assert!(diff.text.ends_with("characters are shown]"));
        assert!(diff.text.chars().count() < ShareRules::N_CHARS_DIFF + 100);
    }
}
