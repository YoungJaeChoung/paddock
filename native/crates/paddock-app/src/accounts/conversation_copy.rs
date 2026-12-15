//! agy 대화 넘기기 실행기: 계정 폴더 사이에서 대화 하나를 점검(`check`)하고 복사(`copy`)하는 스크립트를 띄워 종료 코드를 문장으로 바꾼다.
//!
//! 무엇을 점검하고 어떻게 복사하는지는 core의 `agy_conversation`가 쥐고, 이 모듈은 자식 프로세스를 띄워 제한 시간 안에 끝내고 정리한다.
//! 앱이 끝날 때 남은 자식은 사용량 조회와 같은 등록부(`RUNNING`)로 끝낸다.
use std::time::{Duration, Instant};

use paddock_core::account_session::SessionIdentity;
use paddock_core::agy_conversation::{AgyTransfer, TransferInput, TransferMode, transfer_command};

use super::transcript::REDIRECTED;
use crate::usage::child::{RUNNING, kill_process, spawn, spawn_line_reader};

/// 제한 시간(스크립트 안의 `timeout`) 뒤에 앱이 더 기다리는 여유. 이 안에 안 끝나면 앱이 프로세스를 끝낸다.
const GRACE: Duration = Duration::from_secs(10);

/// 스크립트 출력을 읽어 버리는 상한(출력은 쓰지 않지만 파이프가 차서 멈추지 않게 읽는다).
const N_OUTPUT_LIMIT: usize = 64 * 1024;

/// 넘기기 스크립트를 한 번 실행하고 종료 코드를 돌려준다. 띄우지 못했거나 제한 시간을 넘겨 끝냈으면 -1이다.
///
/// Examples
/// --------
/// | 상황                             | 결과 |
/// |----------------------------------|------|
/// | 스크립트가 0으로 끝남            | 0    |
/// | 스크립트가 13으로 끝남           | 13   |
/// | 프로그램을 못 띄움               | -1   |
/// | 제한 시간 + 여유를 넘김          | -1   |
pub fn run_transfer(input: &TransferInput) -> i32 {
    let invocation = transfer_command(input);
    let limit = Duration::from_secs(input.mode.limit_seconds()) + GRACE;
    let mut code = -1;
    if let Ok(mut child) = spawn(&invocation) {
        let pid = child.id();
        if let Ok(mut running) = RUNNING.lock() {
            running.push((pid, invocation.own_process_group, invocation.kill_tree));
        }
        // 읽는 쪽을 끝까지 쥐어 자식이 쓰다 막히지 않게 한다.
        let _output = child.stdout.take().map(|stdout| spawn_line_reader(stdout, N_OUTPUT_LIMIT));
        drop(child.stdin.take());
        let deadline = Instant::now() + limit;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    code = status.code().unwrap_or(-1);
                    break;
                }
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
                _ => {
                    kill_process(pid, invocation.own_process_group, invocation.kill_tree);
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
        if invocation.own_process_group {
            // 자식은 끝났어도 같은 프로세스 그룹에 남은 손자가 없게 한다.
            kill_process(pid, true, false);
        }
        if let Ok(mut running) = RUNNING.lock() {
            running.retain(|(running_pid, _, _)| *running_pid != pid);
        }
    }
    code
}

/// 점검을 실행하고 거부 문장을 돌려준다. 통과하면 None이다.
pub fn check_transfer(input: &TransferInput) -> Option<String> {
    debug_assert!(input.mode == TransferMode::Check);
    AgyTransfer::check_message(run_transfer(input), SessionIdentity::MISSING_FILE, REDIRECTED)
}

/// 복사를 실행하고 실패 문장을 돌려준다. 끝났으면 None이다.
pub fn copy_transfer(input: &TransferInput) -> Option<String> {
    debug_assert!(input.mode == TransferMode::Copy);
    AgyTransfer::copy_message(run_transfer(input), input.session_id)
}

#[cfg(all(test, unix))]
mod tests {
    use paddock_core::agy_conversation::TransferInput;

    use super::*;

    const ID: &str = "0b9f2f77-6a1e-4a4c-9d33-2f7a5d1c1a10";

    #[test]
    fn test_c_agy_5_a_conversation_is_checked_then_copied_between_two_temporary_account_folders() {
        let dir = tempfile::tempdir().unwrap();
        let (source, target) = (dir.path().join("source"), dir.path().join("target"));
        for folder in [&source, &target] {
            std::fs::create_dir_all(folder.join("antigravity-cli").join("conversations")).unwrap();
            std::fs::write(folder.join("antigravity-cli").join("antigravity-oauth-token"), "T").unwrap();
        }
        let source_text = source.to_string_lossy().into_owned();
        let target_text = target.to_string_lossy().into_owned();
        let input = |mode: TransferMode| TransferInput {
            mode,
            source_folder: Some(&source_text),
            target_folder: &target_text,
            session_id: ID,
            wsl_distribution: None,
        };
        // 원본에 대화가 없다: 점검이 \`MISSING_FILE\`로 거부한다.
        assert_eq!(check_transfer(&input(TransferMode::Check)).as_deref(), Some(SessionIdentity::MISSING_FILE));
        let db = source.join("antigravity-cli").join("conversations").join(format!("{ID}.db"));
        std::fs::write(&db, "db").unwrap();
        assert_eq!(check_transfer(&input(TransferMode::Check)), None);
        assert_eq!(run_transfer(&input(TransferMode::Copy)), 0);
        assert_eq!(copy_transfer(&input(TransferMode::Copy)), None, "an equal copy is already there");
        let copied = target.join("antigravity-cli").join("conversations").join(format!("{ID}.db"));
        assert_eq!(std::fs::read_to_string(copied).unwrap(), "db");
        assert!(RUNNING.lock().unwrap().is_empty(), "no child is left registered");
    }
}
