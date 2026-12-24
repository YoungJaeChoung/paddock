//! 읽기 전용 세션 Fork 실행기: 원본 세션을 건드리지 않고 백그라운드에서 단발 감수/질문을 실행한다.
//!
//! - `agy`는 공용 `/tmp` 대신 사용자 전용 `~/.paddock/fork-tmp/<id>`(Unix 0700)에 대화 DB·WAL을
//!   복사 전후 시그니처 검증과 함께 격리 복사하고, 완료 시 Drop 가드로 즉시 삭제한다.
//! - 앱 비정상 종료로 남은 오래된 임시 폴더는 실행 시 자동 청소한다.
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use paddock_core::agent_account::Runtime;
use paddock_core::another_ai::fork::{
    CheckVerdict, ForkTarget, build_fork_plan, extract_response_text, parse_verdict,
};

use crate::usage::child::{OutputChunk, RUNNING, kill_process, spawn, spawn_line_reader};
use crate::usage::wsl;

/// 표준 출력 읽기 상한(2 MiB).
const N_OUTPUT_LIMIT: usize = 2 * 1024 * 1024;
/// 잔여 격리 폴더를 자동 청소할 기준 나이(1시간).
const STALE_FORK_DIR_AGE: Duration = Duration::from_secs(3600);
/// `agy` DB 복사 시 torn read를 피하기 위한 최대 재시도 횟수.
const MAX_SNAPSHOT_RETRIES: usize = 2;

/// Fork 원문 실행 결과(자유 의견 질문·킥오프 생성용).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkRawResult {
    pub text: String,
    pub is_forked: bool,
    pub elapsed_ms: u64,
}

/// Fork 감수 실행 결과(구조화 판정용).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkRunResult {
    pub verdict: CheckVerdict,
    pub is_forked: bool,
    pub elapsed_ms: u64,
}

/// Drop 시 격리 임시 폴더를 반드시 삭제하는 가드.
struct IsolatedDirGuard {
    path: PathBuf,
}

impl Drop for IsolatedDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// 사용자 전용 격리 임시 폴더 루트(`~/.paddock/fork-tmp`).
pub fn fork_tmp_root() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".paddock").join("fork-tmp"))
}

/// 비정상 종료 등으로 남은 오래된 격리 임시 폴더를 청소한다.
pub fn cleanup_stale_fork_dirs(
    root: &Path,
    max_age: Duration,
) {
    let Ok(entries) = fs::read_dir(root) else { return };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        let is_old = meta
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= max_age);
        if is_old && meta.is_dir() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

#[cfg(unix)]
fn set_mode(
    path: &Path,
    mode: u32,
) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn set_mode(
    _path: &Path,
    _mode: u32,
) {}

fn file_sig(path: &Path) -> Option<(u64, Option<SystemTime>)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

fn copy_file_private(
    src: &Path,
    dst: &Path,
) -> Result<(), String> {
    fs::copy(src, dst).map_err(|e| format!("copy {} failed: {e}", src.display()))?;
    set_mode(dst, 0o600);
    Ok(())
}

fn copy_dir_recursive(
    src: &Path,
    dst: &Path,
) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("mkdir {} failed: {e}", dst.display()))?;
    set_mode(dst, 0o700);
    for entry in fs::read_dir(src).map_err(|e| format!("readdir {} failed: {e}", src.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let ty = entry.file_type().map_err(|e| e.to_string())?;
        // 심볼릭 링크는 따라가지 않는다.
        if ty.is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else if ty.is_file() {
            copy_file_private(&entry.path(), &target)?;
        }
    }
    Ok(())
}

/// `agy` 원본 `--gemini_dir`에서 인증 파일과 단일 대화 스냅샷을 격리 폴더로 복사한다.
///
/// 복사 전후 `.db`·`.db-wal` 시그니처를 대조해 실행 중 torn read를 감지하면 재시도한다.
fn prepare_agy_isolated_dir(
    root: &Path,
    source_gemini_dir: &Path,
    session_id: Option<&str>,
) -> Result<IsolatedDirGuard, String> {
    fs::create_dir_all(root).map_err(|e| format!("create fork-tmp root failed: {e}"))?;
    set_mode(root, 0o700);
    cleanup_stale_fork_dirs(root, STALE_FORK_DIR_AGE);

    let nonce: u64 = rand::random();
    let dir = root.join(format!("agy-{nonce:016x}"));
    fs::create_dir(&dir).map_err(|e| format!("create isolated dir failed: {e}"))?;
    set_mode(&dir, 0o700);
    let guard = IsolatedDirGuard { path: dir.clone() };

    let src_data = source_gemini_dir.join("antigravity-cli");
    let dst_data = dir.join("antigravity-cli");
    fs::create_dir_all(dst_data.join("conversations")).map_err(|e| e.to_string())?;
    fs::create_dir_all(dst_data.join("brain")).map_err(|e| e.to_string())?;
    set_mode(&dst_data, 0o700);

    let token_src = src_data.join("antigravity-oauth-token");
    if !token_src.is_file() {
        return Err(format!("agy auth token not found at {}", token_src.display()));
    }
    for name in ["antigravity-oauth-token", "settings.json", "installation_id"] {
        let src = src_data.join(name);
        if src.is_file() {
            copy_file_private(&src, &dst_data.join(name))?;
        }
    }

    if let Some(id) = session_id {
        let src_db = src_data.join("conversations").join(format!("{id}.db"));
        if !src_db.is_file() {
            return Err(format!("agy conversation db not found at {}", src_db.display()));
        }
        let src_wal = src_data.join("conversations").join(format!("{id}.db-wal"));
        let dst_db = dst_data.join("conversations").join(format!("{id}.db"));
        let dst_wal = dst_data.join("conversations").join(format!("{id}.db-wal"));
        let mut snapped = false;
        for _ in 0..MAX_SNAPSHOT_RETRIES {
            // 이전 시도의 옛 WAL이 새 DB와 섞이지 않도록 시도마다 사본을 먼저 지운다.
            let _ = fs::remove_file(&dst_db);
            let _ = fs::remove_file(&dst_wal);
            let db_before = file_sig(&src_db);
            let wal_before = file_sig(&src_wal);
            if src_db.is_file() {
                copy_file_private(&src_db, &dst_db)?;
            }
            if src_wal.is_file() {
                copy_file_private(&src_wal, &dst_wal)?;
            }
            if file_sig(&src_db) == db_before && file_sig(&src_wal) == wal_before {
                snapped = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if !snapped {
            return Err("agy conversation db changed during snapshot copy".to_string());
        }
        let src_brain = src_data.join("brain").join(id);
        if src_brain.is_dir() {
            copy_dir_recursive(&src_brain, &dst_data.join("brain").join(id))?;
        }
    }

    Ok(guard)
}

/// 읽기 전용 Fork를 실행해 모델의 원문 응답 텍스트를 돌려준다(자유 의견 질문·킥오프 기준 생성용).
pub fn run_fork_raw(
    target: &ForkTarget,
    prompt: &str,
    timeout: Duration,
) -> Result<ForkRawResult, String> {
    let started = Instant::now();
    let mut effective_target = target.clone();
    let _guard = if target.provider == "agy" && target.isolated_dir.is_none() {
        let root = fork_tmp_root().ok_or_else(|| "HOME directory is not set".to_string())?;
        let source = resolve_agy_source_dir(target)?;
        let guard = prepare_agy_isolated_dir(&root, &source, target.session_id.as_deref())?;
        effective_target.isolated_dir = Some(guard.path.to_string_lossy().into_owned());
        Some(guard)
    } else {
        None
    };

    let plan = build_fork_plan(&effective_target, prompt).map_err(|e| format!("fork plan error: {e:?}"))?;
    let mut child = spawn(&plan.invocation).map_err(|e| format!("spawn {} failed: {e}", plan.invocation.program))?;
    let pid = child.id();
    if let Ok(mut running) = RUNNING.lock() {
        running.push((pid, plan.invocation.own_process_group, plan.invocation.kill_tree));
    }

    let deadline = Instant::now() + timeout;
    let reader = child.stdout.take().map(|stdout| spawn_line_reader(stdout, N_OUTPUT_LIMIT));
    // 프롬프트가 파이프 버퍼(64KiB)보다 클 때 자식이 읽지 않아도 timeout 루프가 막히지 않도록 별도 스레드에서 쓴다.
    if let Some(mut stdin) = child.stdin.take()
        && plan.prompt_via_stdin
    {
        let payload = prompt.as_bytes().to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&payload);
            let _ = stdin.flush();
        });
    }

    let mut exit_ok = false;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_ok = status.success();
                break;
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                timed_out = true;
                kill_process(pid, plan.invocation.own_process_group, plan.invocation.kill_tree);
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            Err(_) => break,
        }
    }
    if plan.invocation.own_process_group {
        kill_process(pid, true, false);
    }
    if let Ok(mut running) = RUNNING.lock() {
        running.retain(|(running_pid, _, _)| *running_pid != pid);
    }

    let mut lines = Vec::new();
    let mut too_large = false;
    if let Some(rx) = reader {
        while let Ok(chunk) = rx.recv_timeout(Duration::from_millis(200)) {
            match chunk {
                OutputChunk::Line(line) => lines.push(line),
                OutputChunk::End => break,
                OutputChunk::TooLarge => {
                    too_large = true;
                    break;
                }
            }
        }
    }
    let raw = lines.join("\n");

    if timed_out {
        return Err(format!("{} fork check timed out after {}s", target.provider, timeout.as_secs()));
    }
    if too_large {
        return Err(format!("{} fork check output exceeded limit", target.provider));
    }
    if !exit_ok {
        let detail = extract_response_text(&raw).unwrap_or_else(|e| e);
        let msg = if detail.trim().is_empty() {
            format!("{} fork check exited with error", target.provider)
        } else {
            format!("{} fork check failed: {}", target.provider, detail.chars().take(160).collect::<String>())
        };
        return Err(msg);
    }
    let text = extract_response_text(&raw)?;
    Ok(ForkRawResult {
        text,
        is_forked: plan.is_forked,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

/// `agy` 원본 `--gemini_dir`의 로컬 접근 경로를 해석한다(WSL이면 `mapping.to_local`로 변환).
fn resolve_agy_source_dir(target: &ForkTarget) -> Result<PathBuf, String> {
    if target.runtime == Runtime::Wsl {
        let (_, mapping) = wsl::mapping_of(target.wsl_distribution.as_deref())
            .ok_or_else(|| "WSL mapping not found for agy fork".to_string())?;
        let linux_dir = target
            .config_dir
            .clone()
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| format!("{}/.gemini", mapping.linux_home.trim_end_matches('/')));
        let local = mapping
            .to_local(&linux_dir)
            .ok_or_else(|| format!("could not map WSL agy dir {linux_dir}"))?;
        Ok(PathBuf::from(local))
    } else {
        target
            .config_dir
            .as_deref()
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .or_else(|| std::env::var_os("USERPROFILE"))
                    .map(|h| PathBuf::from(h).join(".gemini"))
            })
            .ok_or_else(|| "agy gemini_dir not found".to_string())
    }
}

/// 읽기 전용 Fork 감수를 실행하고 구조화 판정(`CheckVerdict`)을 돌려준다.
pub fn run_fork_check(
    target: &ForkTarget,
    prompt: &str,
    timeout: Duration,
) -> Result<ForkRunResult, String> {
    let raw = run_fork_raw(target, prompt, timeout)?;
    Ok(ForkRunResult {
        verdict: parse_verdict(&raw.text),
        is_forked: raw.is_forked,
        elapsed_ms: raw.elapsed_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_prepare_agy_isolated_dir_copies_snapshot_and_drop_removes_it() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src_gemini");
        let root = tmp.path().join("fork_tmp");
        let sid = "faa6e13f-02d8-4c2a-9eba-9d35c4cc9048";
        let conv = src.join("antigravity-cli").join("conversations");
        let brain = src.join("antigravity-cli").join("brain").join(sid);
        fs::create_dir_all(&conv).unwrap();
        fs::create_dir_all(&brain).unwrap();
        fs::write(src.join("antigravity-cli").join("antigravity-oauth-token"), "tok").unwrap();
        fs::write(conv.join(format!("{sid}.db")), "sqlite-bytes").unwrap();
        fs::write(brain.join("note.md"), "hello").unwrap();

        let isolated_path = {
            let guard = prepare_agy_isolated_dir(&root, &src, Some(sid)).unwrap();
            assert!(guard.path.join("antigravity-cli/antigravity-oauth-token").is_file());
            assert!(guard.path.join(format!("antigravity-cli/conversations/{sid}.db")).is_file());
            assert!(guard.path.join(format!("antigravity-cli/brain/{sid}/note.md")).is_file());
            guard.path.clone()
        };
        assert!(!isolated_path.exists(), "Drop guard must delete isolated dir");
    }

    #[test]
    fn test_cleanup_stale_fork_dirs_removes_expired_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let stale = tmp.path().join("agy-old");
        fs::create_dir_all(&stale).unwrap();
        cleanup_stale_fork_dirs(tmp.path(), Duration::from_secs(0));
        assert!(!stale.exists());
    }
}
