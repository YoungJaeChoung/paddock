//! 계정 바꾸기의 작업 스레드 몫: 대화 파일 찾기, 대상 계정의 터미널 요청, 옛 CLI 멈추기, 새 터미널 열기. 창을 모르는 순서만 둔다.
//!
//! Claude 이어 열기는 `locate_transcript` → `account_want(--resume <경로>)` → `STOP_AGENT` → `open_new_terminal`이다. 앞 단계가 실패하면 뒤 단계는 하지 않으므로
//! 대화 파일이 없거나 계정이 거부하면 터미널은 그대로다(옛 CLI는 멈추지 않는다).
//!
//! agy 이어 열기는 같은 순서에 대화 넘기기가 끼어든다: 넘길 수 있는지 점검 → `account_want(--conversation <ID>)` → 다시 점검 → `STOP_AGENT` → 대화 복사 → `open_new_terminal`.
//! agy는 대화를 계정 폴더 안에 두므로, 옛 agy가 끝난 뒤에야 복사하고 복사가 실패하면 새 터미널을 열지 않는다(원본은 어떤 경우에도 바뀌지 않는다).
use std::path::PathBuf;
use std::time::Duration;

use paddock_core::account_launch::Permissions;
use paddock_core::account_session::{Resume, SessionIdentity, SwitchSource};
use paddock_core::agent_account::{AccountProfile, Runtime};
use paddock_core::agy_conversation::{TransferInput, TransferMode};
use paddock_protocol::frame::Frame;
use paddock_protocol::message::{
    CheckIdle, CheckIdleReply, Conversation, Kill, StopAgent, StopAgentReply, TerminalState, kind,
};
use paddock_protocol::shared_config::native_profile_directory;

use super::conversation_copy::{check_transfer, copy_transfer};
use super::launch::account_want;
use super::transcript::{ConfigFolder, Found, locate_transcript, still_there};
use crate::daemon_client::Outbox;
use crate::startup::{connect_daemon, open_new_terminal};
use crate::terminal::session::{TerminalSession, Want};
use crate::usage::files::native_default_config_dir;
use crate::usage::wsl;

/// 데몬이 `STOP_AGENT`에 답하기를 기다리는 최대 시간(데몬은 10초까지 기다려 답한다).
const STOP_REPLY_WAIT: Duration = Duration::from_secs(13);

/// 데몬이 `CHECK_IDLE`에 답하기를 기다리는 최대 시간(WSL 조사는 4초까지 걸린다).
const CHECK_REPLY_WAIT: Duration = Duration::from_secs(6);

/// agy 대화를 두 계정 폴더 사이에서 넘길 때 필요한 값(모두 그 환경의 경로다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handover {
    /// 원본 계정 폴더. None이면 스크립트가 홈의 `.gemini`를 쓴다.
    pub source_folder: Option<String>,
    pub target_folder: String,
    /// 스크립트를 실행할 WSL 배포판. None이면 이 컴퓨터에서 실행한다.
    pub wsl_distribution: Option<String>,
}

/// 이어 열기가 같은 대화를 새 계정에 건네는 방법: Claude는 대화 파일을 찾아 그 경로를 건네고, agy는 대화를 계정 폴더로 복사한다.
#[derive(Clone, Debug)]
pub enum Carry {
    /// 대화 파일을 찾을 두 설정 폴더(출처 계정 폴더, CLI가 지금 쓰는 폴더).
    Transcript {
        origin: ConfigFolder,
        current: ConfigFolder,
    },
    Conversation(Handover),
}

/// 터미널 하나의 이어 열기에 필요한 값. 창이 모아 작업 스레드로 넘긴다.
pub struct ContinueJob {
    pub daemon_exe: PathBuf,
    pub terminal: u32,
    pub conversation: Conversation,
    pub target: AccountProfile,
    pub carry: Carry,
    /// 새 계정 터미널의 시작 폴더(WSL이면 대화의 Linux 폴더).
    pub folder: Option<String>,
    pub home: String,
    pub permissions: Permissions,
}

/// 이어 열기·계정 시작이 끝났을 때의 결과: 새 터미널과 탭 이름 후보.
pub type Outcome = Result<(TerminalSession, Option<String>), String>;

/// 터미널이 실행 중인 Claude의 출처: 도구·환경·계정. Claude가 아니거나 대화를 모르면 None이다.
pub fn source_of(
    state: &TerminalState,
    shell: &str,
    distribution: Option<&str>,
) -> Option<SwitchSource> {
    let conversation = state.conversation.as_ref()?;
    let is_wsl = shell == "wsl";
    let distribution = is_wsl
        .then(|| {
            distribution.map(str::to_string).or_else(|| crate::shell_choice::machine_default_distribution().cloned())
        })
        .flatten();
    Some(SwitchSource {
        provider: conversation.provider.clone(),
        runtime: if is_wsl { Runtime::Wsl } else { Runtime::Native },
        wsl_distribution: distribution,
        account_id: state.account.as_ref().and_then(|scope| scope.profile.as_ref()).map(|profile| profile.id.clone()),
    })
}

/// 대화 파일을 찾을 두 설정 폴더(출처 계정 폴더, CLI가 지금 쓰는 폴더). WSL 폴더는 배포판의 홈으로 정한다.
pub fn config_folders(
    state: &TerminalState,
    source: &SwitchSource,
    conversation: &Conversation,
) -> Result<(ConfigFolder, ConfigFolder), String> {
    let profile = state.account.as_ref().and_then(|scope| scope.profile.as_ref());
    match source.runtime {
        Runtime::Native => {
            let origin = profile.map_or_else(
                || native_default_config_dir("claude").to_string_lossy().into_owned(),
                native_profile_directory,
            );
            let current =
                conversation.config_dir.clone().filter(|dir| !dir.is_empty()).unwrap_or_else(|| origin.clone());
            Ok((ConfigFolder::native(&origin), ConfigFolder::native(&current)))
        }
        Runtime::Wsl => {
            let (_, mapping) = wsl::mapping_of(source.wsl_distribution.as_deref())
                .ok_or_else(|| "Open this WSL terminal on its Windows device.".to_string())?;
            let home = mapping.linux_home.clone();
            let origin = match profile {
                Some(profile) => format!("{home}/.paddock/agent-profiles/{}/{}", profile.id, profile.provider),
                None => format!("{home}/.claude"),
            };
            let current =
                conversation.config_dir.clone().filter(|dir| dir.starts_with('/')).unwrap_or_else(|| origin.clone());
            Ok((ConfigFolder::wsl(&origin, mapping.clone()), ConfigFolder::wsl(&current, mapping)))
        }
    }
}

/// agy 대화를 넘길 두 계정 폴더. 원본은 agy가 알린 폴더(기본 폴더면 None), 대상은 대상 계정의 폴더다.
///
/// 이 컴퓨터 계정은 앱의 계정 폴더, WSL 계정은 그 배포판 사용자의 홈 아래 계정 폴더다. WSL 홈을 알 수 없으면 그 문장이 오류다.
pub fn handover_of(
    conversation: &Conversation,
    target: &AccountProfile,
) -> Result<Handover, String> {
    let source_folder = conversation
        .config_dir
        .clone()
        .filter(|dir| !dir.is_empty() && (target.runtime == Runtime::Native || dir.starts_with('/')));
    let handover = match target.runtime {
        Runtime::Native => {
            Handover { source_folder, target_folder: native_profile_directory(target), wsl_distribution: None }
        }
        Runtime::Wsl => {
            let (distribution, mapping) = wsl::mapping_of(target.wsl_distribution.as_deref())
                .ok_or_else(|| "Open this WSL terminal on its Windows device.".to_string())?;
            Handover {
                source_folder,
                target_folder: format!(
                    "{}/.paddock/agent-profiles/{}/{}",
                    mapping.linux_home, target.id, target.provider
                ),
                wsl_distribution: Some(distribution),
            }
        }
    };
    Ok(handover)
}

/// 옛 CLI를 멈추게 하고(`STOP_AGENT`) 답을 기다린다. 멈추지 못하면 그 문장이 오류다.
///
/// agy는 한 프로세스가 대화를 바꿀 수 있어 대화 ID도 함께 보낸다(그 사이 다른 대화로 옮겼으면 데몬이 멈추지 않는다).
fn stop_old_cli(
    daemon_exe: &std::path::Path,
    terminal: u32,
    conversation: &Conversation,
) -> Result<(), String> {
    let connection =
        connect_daemon(daemon_exe).map_err(|error| format!("The terminal daemon is unavailable: {error}"))?;
    let is_agy = conversation.provider == "agy";
    let request = StopAgent {
        id: terminal,
        pid: conversation.pid,
        start_mark: conversation.start_mark,
        session_id: is_agy.then(|| conversation.session_id.clone()),
    };
    connection.send(&Frame::json(kind::STOP_AGENT, &request)).map_err(|error| error.to_string())?;
    let tool = if is_agy { "Antigravity" } else { "Claude" };
    let reply = connection
        .wait_for_any(&[kind::STOP_AGENT_REPLY], STOP_REPLY_WAIT)
        .ok_or_else(|| format!("{tool} did not stop in time. Exit it in the terminal before switching accounts."))?;
    let reply: StopAgentReply = reply.parse_json().map_err(|error| error.to_string())?;
    if reply.stopped { Ok(()) } else { Err(reply.message) }
}

/// 이어 열기의 작업 스레드 몫. Claude는 대화 파일 찾기부터, agy는 대화 넘기기 점검부터 시작한다.
pub fn run_continue(job: ContinueJob) -> Outcome {
    match job.carry.clone() {
        Carry::Transcript { origin, current } => continue_transcript(job, &origin, &current),
        Carry::Conversation(handover) => continue_conversation(job, &handover),
    }
}

/// agy 이어 열기: 점검 → 새 계정 터미널 요청 → 다시 점검 → 옛 agy 멈추기 → 대화 복사 → 새 터미널 열기.
///
/// 멈추기 전 두 번의 점검은 아무것도 쓰지 않는다. 멈춘 뒤 복사가 실패하면 새 터미널을 열지 않고 직접 이어 열 명령을 알린다.
fn continue_conversation(
    job: ContinueJob,
    handover: &Handover,
) -> Outcome {
    let session_id = job.conversation.session_id.clone();
    let input = |mode: TransferMode| TransferInput {
        mode,
        source_folder: handover.source_folder.as_deref(),
        target_folder: &handover.target_folder,
        session_id: &session_id,
        wsl_distribution: handover.wsl_distribution.as_deref(),
    };
    check_transfer(&input(TransferMode::Check)).map_or(Ok(()), Err)?;
    let resume = Resume::SessionId(session_id.clone());
    let want =
        account_want(&job.target, job.folder.as_deref(), &job.home, job.permissions, cfg!(windows), Some(&resume))?;
    // 계정 요청을 만드는 사이 상황이 바뀌었을 수 있어, 멈추기 직전에 한 번 더 점검한다.
    check_transfer(&input(TransferMode::Check)).map_or(Ok(()), Err)?;
    stop_old_cli(&job.daemon_exe, job.terminal, &job.conversation)?;
    copy_transfer(&input(TransferMode::Copy)).map_or(Ok(()), Err)?;
    let title = want.title().map(str::to_string);
    let session = open_new_terminal(&job.daemon_exe, want).map_err(|error| {
        format!("Could not open a terminal: {error} {}", SessionIdentity::agy_resume_hint(&session_id))
    })?;
    Ok((session, title))
}

/// Claude 이어 열기의 작업 스레드 몫: 대화 파일 찾기 → 새 계정 터미널 요청 → 옛 CLI 멈추기 → 새 터미널 열기.
fn continue_transcript(
    job: ContinueJob,
    origin: &ConfigFolder,
    current: &ConfigFolder,
) -> Outcome {
    let found: Found = locate_transcript(origin, current, &job.conversation.session_id, &job.conversation.cwd)?
        .ok_or_else(|| SessionIdentity::MISSING_FILE.to_string())?;
    // CLI가 읽을 경로: WSL 계정은 Linux 경로, 이 컴퓨터 계정은 이 컴퓨터의 경로다.
    let cli_path = if job.target.runtime == Runtime::Wsl {
        found.tool_path.clone()
    } else {
        found.local.to_string_lossy().into_owned()
    };
    let resume = Resume::TranscriptPath(cli_path.clone());
    let want =
        account_want(&job.target, job.folder.as_deref(), &job.home, job.permissions, cfg!(windows), Some(&resume))?;
    // 멈추기 직전에 파일이 아직 있는지 다시 본다. 멈춘 뒤에 잃으면 되돌릴 수 없다.
    still_there(&found)?.then_some(()).ok_or_else(|| SessionIdentity::MISSING_FILE.to_string())?;
    stop_old_cli(&job.daemon_exe, job.terminal, &job.conversation)?;
    let title = want.title().map(str::to_string);
    // 옛 CLI는 이미 멈췄다. 새 터미널을 열지 못하면 사용자가 옛 터미널에서 같은 대화를 직접 이어 열 수 있도록 명령을 알린다.
    let session = open_new_terminal(&job.daemon_exe, want)
        .map_err(|error| format!("Could not open a terminal: {error} {}", SessionIdentity::resume_hint(&cli_path)))?;
    Ok((session, title))
}

/// 터미널 앞쪽이 지금 셸 자신인지 데몬에 다시 읽게 한다. 셸이 아니거나 읽지 못하면 그 문장이 오류다.
///
/// 창이 쥔 상태는 Enter 직후 몇 초 낡을 수 있어 쓰지 않는다(`sleep 30⏎` 직후에 골라도 일하는 터미널을 끝내지 않는다).
fn check_idle(
    connection: &crate::daemon_client::DaemonConnection,
    terminal: u32,
) -> Result<(), String> {
    connection.send(&Frame::json(kind::CHECK_IDLE, &CheckIdle { id: terminal })).map_err(|error| error.to_string())?;
    let reply = connection
        .wait_for_any(&[kind::CHECK_IDLE_REPLY], CHECK_REPLY_WAIT)
        .ok_or_else(|| SessionIdentity::NOT_CHECKED.to_string())?;
    let reply: CheckIdleReply = reply.parse_json().map_err(|error| error.to_string())?;
    if reply.idle { Ok(()) } else { Err(reply.message) }
}

/// 새 터미널을 놓을 탭이 그 사이 닫혀 자리가 없을 때, 데몬에 열어 둔 그 터미널을 끝낸다(남기면 아무도 못 보는 터미널이 데몬에 쌓인다).
pub fn kill_unplaced(
    outbox: &Outbox,
    id: u32,
) {
    let _ = outbox.send(&Frame::json(kind::KILL, &Kill { id }));
}

/// 계정 시작의 작업 스레드 몫: 데몬에서 앞쪽을 지금 다시 읽어 셸일 때만 새 계정 터미널을 연다.
pub fn run_start(
    daemon_exe: PathBuf,
    terminal: u32,
    want: Want,
) -> Outcome {
    let connection =
        connect_daemon(&daemon_exe).map_err(|error| format!("The terminal daemon is unavailable: {error}"))?;
    check_idle(&connection, terminal)?;
    let title = want.title().map(str::to_string);
    let session =
        open_new_terminal(&daemon_exe, want).map_err(|error| format!("Could not open a terminal: {error}"))?;
    Ok((session, title))
}

#[cfg(test)]
mod tests {
    use paddock_core::account_launch::Permissions;

    use super::*;
    #[cfg(unix)]
    use crate::test_support::{DaemonCleanup, TempHome, daemon_exe};

    fn conversation() -> Conversation {
        Conversation {
            provider: "claude".into(),
            session_id: "0b9f2f77-6a1e-4a4c-9d33-2f7a5d1c1a10".into(),
            cwd: "/w".into(),
            config_dir: None,
            pid: 1,
            start_mark: None,
        }
    }

    fn job(
        origin: ConfigFolder,
        daemon_exe: PathBuf,
    ) -> ContinueJob {
        ContinueJob {
            daemon_exe,
            terminal: 1,
            conversation: conversation(),
            target: AccountProfile {
                id: "00000000-0000-4000-8000-000000000002".into(),
                provider: "claude".into(),
                label: "B".into(),
                runtime: Runtime::Native,
                wsl_distribution: None,
            },
            carry: Carry::Transcript { current: origin.clone(), origin },
            folder: None,
            home: "/home/x".into(),
            permissions: Permissions::Ask,
        }
    }

    #[test]
    fn test_c_d77_a_missing_transcript_keeps_the_terminal_unchanged() {
        // 대화 파일이 없으면 데몬에 연결하기 전에 끝난다(없는 데몬 경로를 줘도 `MISSING_FILE`이 먼저다).
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("claude");
        std::fs::create_dir_all(config.join("projects").join("-w")).unwrap();
        let origin = ConfigFolder::native(&config.to_string_lossy());
        let error = run_continue(job(origin, PathBuf::from("/nonexistent/paddock-daemon"))).err().unwrap();
        assert_eq!(error, SessionIdentity::MISSING_FILE);
    }

    #[cfg(unix)]
    #[test]
    fn test_c_d77_start_here_refuses_a_busy_shell_and_opens_the_account_in_an_idle_one() {
        let _home = TempHome::new();
        let _cleanup = DaemonCleanup;
        let exe = daemon_exe();
        let first =
            open_new_terminal(&exe, Want::New { shell: "bash".into(), cwd: None, wsl_distribution: None }).unwrap();
        let terminal = first.id;
        let want = || Want::New { shell: "bash".into(), cwd: None, wsl_distribution: None };
        // 빈 셸: 데몬이 앞쪽을 지금 읽어 셸이면 시작한다.
        let (opened, _) = run_start(exe.clone(), terminal, want()).expect("an idle shell may start an account");
        assert_ne!(opened.id, terminal);
        // 바쁜 셸: Enter 직후(데몬이 저장해 둔 상태가 아직 셸이라고 말할 시각)에 골라도 앞쪽을 지금 읽어 거부한다.
        first.outbox.send(&Frame::new(kind::INPUT, b"sleep 30\n".to_vec())).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let error = run_start(exe.clone(), terminal, want()).err().expect("a running sleep refuses the account");
        assert_eq!(error, SessionIdentity::BUSY_SHELL);
    }

    #[test]
    fn test_c_d78_a_terminal_without_a_tab_to_take_it_is_killed_in_the_daemon() {
        use std::io::Write;
        use std::sync::{Arc, Mutex};
        struct Sink(Arc<Mutex<Vec<u8>>>);
        impl Write for Sink {
            fn write(
                &mut self,
                bytes: &[u8],
            ) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let written = Arc::new(Mutex::new(Vec::new()));
        let outbox = Outbox::spawn(Sink(written.clone()));
        kill_unplaced(&outbox, 41);
        assert!(outbox.flush(Duration::from_secs(5)));
        let bytes = written.lock().unwrap().clone();
        let frame = Frame::read_from(&mut bytes.as_slice()).unwrap();
        assert_eq!(frame.kind, kind::KILL);
        assert_eq!(frame.parse_json::<Kill>().unwrap(), Kill { id: 41 });
    }

    const AGY_SESSION: &str = "0b9f2f77-6a1e-4a4c-9d33-2f7a5d1c1a10";

    fn agy_conversation(config_dir: Option<&str>) -> Conversation {
        Conversation {
            provider: "agy".into(),
            session_id: AGY_SESSION.into(),
            cwd: "/w".into(),
            config_dir: config_dir.map(str::to_string),
            pid: 1,
            start_mark: None,
        }
    }

    fn agy_account(runtime: Runtime) -> AccountProfile {
        AccountProfile {
            id: "00000000-0000-4000-8000-000000000002".into(),
            provider: "agy".into(),
            label: "B".into(),
            runtime,
            wsl_distribution: None,
        }
    }

    #[test]
    fn test_c_agy_6_the_handover_folders_come_from_the_reported_folder_and_the_target_account() {
        let target = agy_account(Runtime::Native);
        // 기본 폴더의 대화는 원본 폴더를 알리지 않는다(스크립트가 홈의 .gemini를 쓴다).
        let default = handover_of(&agy_conversation(None), &target).unwrap();
        // 계정 폴더 위치는 앱 설정 폴더가 정한다(테스트끼리 임시 홈이 달라질 수 있어 끝부분만 본다).
        assert_eq!((default.source_folder.clone(), default.wsl_distribution.clone()), (None, None));
        assert!(default.target_folder.ends_with(&format!("/agent-profiles/{}/agy", target.id)), "{default:?}");
        // 다른 계정 폴더의 대화는 그 폴더가 원본이다. 빈 글자는 알린 것이 아니다.
        let other = handover_of(&agy_conversation(Some("/acc/it's")), &target).unwrap();
        assert_eq!(other.source_folder.as_deref(), Some("/acc/it's"));
        assert_eq!(handover_of(&agy_conversation(Some("")), &target).unwrap().source_folder, None);
    }

    #[test]
    fn test_c_agy_6_a_conversation_the_source_lacks_ends_before_the_daemon_and_changes_nothing() {
        // 원본에 대화가 없으면 데몬에 연결하기 전에 점검에서 끝난다(없는 데몬 경로를 줘도 \`MISSING_FILE\`이 먼저다).
        let dir = tempfile::tempdir().unwrap();
        let (source, target) = (dir.path().join("source"), dir.path().join("target"));
        for folder in [&source, &target] {
            std::fs::create_dir_all(folder.join("antigravity-cli").join("conversations")).unwrap();
            std::fs::write(folder.join("antigravity-cli").join("antigravity-oauth-token"), "TOKEN").unwrap();
        }
        let mut agy_job = job(ConfigFolder::native(""), PathBuf::from("/nonexistent/paddock-daemon"));
        agy_job.conversation = agy_conversation(None);
        agy_job.target = agy_account(Runtime::Native);
        agy_job.carry = Carry::Conversation(Handover {
            source_folder: Some(source.to_string_lossy().into_owned()),
            target_folder: target.to_string_lossy().into_owned(),
            wsl_distribution: None,
        });
        let error = run_continue(agy_job).err().unwrap();
        assert_eq!(error, SessionIdentity::MISSING_FILE);
        assert!(!target.join("antigravity-cli").join("paddock-transfer").exists(), "nothing was written to the target");
    }

    #[test]
    fn test_c_agy_6_a_target_that_is_not_signed_in_ends_before_the_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let (source, target) = (dir.path().join("source"), dir.path().join("target"));
        let conversations = source.join("antigravity-cli").join("conversations");
        std::fs::create_dir_all(&conversations).unwrap();
        std::fs::write(conversations.join(format!("{AGY_SESSION}.db")), "db").unwrap();
        std::fs::create_dir_all(target.join("antigravity-cli")).unwrap();
        let mut agy_job = job(ConfigFolder::native(""), PathBuf::from("/nonexistent/paddock-daemon"));
        agy_job.conversation = agy_conversation(None);
        agy_job.target = agy_account(Runtime::Native);
        agy_job.carry = Carry::Conversation(Handover {
            source_folder: Some(source.to_string_lossy().into_owned()),
            target_folder: target.to_string_lossy().into_owned(),
            wsl_distribution: None,
        });
        let error = run_continue(agy_job).err().unwrap();
        assert!(error.starts_with("Sign in to the selected account first"), "{error}");
    }
}
