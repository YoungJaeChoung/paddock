//! 창이 열릴 때 파일에서 읽는 것: 보낼 곳으로 올릴 계정, 지난 기억, 원래 터미널과 대상 터미널의 대화 기록 위치.
//!
//! 파일을 읽고 `wsl.exe`를 띄울 수 있어 모두 작업 스레드에서 부른다.
use std::path::PathBuf;

use paddock_core::agent_account::Runtime;
use paddock_core::agent_provider::{FolderBy, Providers};
use paddock_core::agent_resume::{AgentResume, claude_session_from_text, is_session_id};
use paddock_core::another_ai::agy_transcript::transcript_path;
use paddock_core::another_ai::share_picks::SharePicks;
use paddock_protocol::message::{Conversation, TerminalState};

use super::context::TurnsSource;
use super::dialog_model::{Account, Origin, account_names, list_accounts};
use super::store::AnotherAiStore;
use crate::accounts::launch::account_want;
use crate::accounts::store::registered_profiles;
use crate::accounts::switch_job::{config_folders, source_of};
use crate::accounts::transcript::{ConfigFolder, locate_transcript};
use crate::settings::Settings;
use crate::shell_choice::machine_default_distribution;
use crate::usage::files::assert_plain_path;
use crate::usage::wsl;

/// 기본 CLI는 등록 계정이 아니라 이 창에서 새 터미널을 열 수 없다는 글.
const NO_NEW_TERMINAL: &str = "A new terminal cannot be opened for the default CLI";

/// 창을 채우는 값.
pub struct StartRead {
    pub accounts: Vec<Account>,
    pub picks: SharePicks,
}

/// 보낼 곳으로 올릴 계정마다 이 폴더에서 새 터미널을 열 수 있는지 확인하고, 지난 기억을 읽는다.
///
/// 등록 계정은 계정 터미널을 만들 수 있는지(폴더가 있는지, 같은 실행 환경인지)를 터미널을 열 때와 같은 규칙으로 확인한다.
/// 기본 CLI는 새 터미널을 열지 않으므로 늘 못 연다고 적는다(이미 떠 있는 터미널은 창이 따로 찾는다).
pub fn read_start(
    origin: &Origin,
    store: &AnotherAiStore,
) -> StartRead {
    let mut origin = origin.clone();
    if origin.runtime == Runtime::Wsl && origin.distribution.is_none() {
        origin.distribution = machine_default_distribution().cloned();
    }
    let has_default = |provider: &str| {
        default_folder(provider, origin.runtime, origin.distribution.as_deref())
            .is_some_and(|(_, local)| local.is_dir())
    };
    let listed = list_accounts(&registered_profiles(), &origin, &has_default);
    let names = account_names(&listed);
    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default();
    let accounts = listed
        .into_iter()
        .zip(names)
        .map(|(listed, name)| {
            let open = match &listed.scope.profile {
                Some(profile) => account_want(
                    profile,
                    Some(&origin.folder),
                    &home,
                    Settings::load().agent_permissions(),
                    cfg!(windows),
                    None,
                )
                .map(|_| ()),
                None => Err(NO_NEW_TERMINAL.to_string()),
            };
            Account { listed, name, open }
        })
        .collect();
    StartRead { accounts, picks: store.load_share_picks() }
}

/// 기본 CLI의 설정 폴더. 이 컴퓨터는 계정 변수(`CODEX_HOME` 등)가 있으면 그 폴더, 아니면 홈 아래 도구의 기본 폴더다.
fn default_folder(
    provider: &str,
    runtime: Runtime,
    distribution: Option<&str>,
) -> Option<(String, PathBuf)> {
    let tool = Providers::find(provider)?;
    match runtime {
        Runtime::Native => {
            let configured = match tool.folder_by {
                FolderBy::Environment(variable) => std::env::var(variable).ok().filter(|folder| !folder.is_empty()),
                FolderBy::Argument(_) => None,
            };
            let local = configured
                .map(PathBuf::from)
                .or_else(|| std::env::home_dir().map(|home| home.join(tool.default_folder)))?;
            Some((local.to_string_lossy().into_owned(), local))
        }
        Runtime::Wsl => {
            let (_, mapping) = wsl::mapping_of(distribution)?;
            let folder = format!("{}/{}", mapping.linux_home.trim_end_matches('/'), tool.default_folder);
            let local = PathBuf::from(mapping.to_local(&folder)?);
            Some((folder, local))
        }
    }
}

/// 터미널에서 이어 가는 Claude 대화의 기록 파일. 다른 도구이거나 대화를 모르거나 파일을 못 찾으면 None이다.
pub fn transcript_of(
    state: &TerminalState,
    shell: &str,
    distribution: Option<&str>,
) -> Option<PathBuf> {
    let conversation = state.conversation.as_ref().filter(|conversation| conversation.provider == "claude")?;
    let source = source_of(state, shell, distribution)?;
    let (origin, current) = config_folders(state, &source, conversation).ok()?;
    // 데몬은 프로세스마다 처음 찾은 대화를 기억하므로 같은 프로세스에서 /clear·/resume을 하면 옛 대화일 수 있다.
    let live = live_conversation(conversation, &current);
    let found = locate_transcript(&origin, &current, &live.session_id, &live.cwd).ok()?;
    found.map(|found| found.local)
}

/// Claude가 그 프로세스에 남기는 `sessions/<pid>.json`로 지금 이어 가는 대화를 확인한다.
///
/// 기록을 못 읽거나 이 프로세스의 대화형 기록이 아니거나 대화 ID가 알아볼 수 없으면 데몬이 알려 준 대화를 그대로 돌려준다.
/// 기록의 대화가 다르면 그 대화의 ID(와 폴더)로 바꾼다. 읽기만 하며 링크는 따라가지 않는다.
fn live_conversation(
    conversation: &Conversation,
    config_folder: &ConfigFolder,
) -> Conversation {
    let separator = config_folder.separator;
    let tool_path = format!(
        "{}{separator}sessions{separator}{}.json",
        config_folder.tool.trim_end_matches(separator),
        conversation.pid
    );
    let local = match &config_folder.mapping {
        Some(mapping) => mapping.to_local(&tool_path).map(PathBuf::from),
        None => Some(PathBuf::from(tool_path)),
    };
    let text = local.filter(|path| assert_plain_path(path, false).is_ok()).and_then(|path| {
        let mut text = String::new();
        let file = std::fs::File::open(path).ok()?;
        std::io::Read::read_to_string(
            &mut std::io::Read::take(file, AgentResume::N_MAX_RECORD_BYTES as u64 + 1),
            &mut text,
        )
        .ok()?;
        Some(text)
    });
    let recorded = text.and_then(|text| claude_session_from_text(&text, conversation.pid, None));
    match recorded {
        Some(recorded) => Conversation {
            session_id: recorded.session_id,
            cwd: if recorded.cwd.is_empty() { conversation.cwd.clone() } else { recorded.cwd },
            ..conversation.clone()
        },
        None => conversation.clone(),
    }
}

/// 터미널에서 이어 가는 Antigravity 대화의 평문 기록 파일. 다른 도구이거나 대화를 모르거나 파일이 없으면 None이다.
///
/// 계정 폴더는 터미널의 agy가 알린 폴더, 없으면 기본 폴더다. 링크이거나 일반 파일이 아니면 읽지 않는다.
pub fn agy_transcript_of(
    state: &TerminalState,
    shell: &str,
    distribution: Option<&str>,
) -> Option<PathBuf> {
    let conversation = state.conversation.as_ref().filter(|conversation| conversation.provider == "agy")?;
    if !is_session_id(&conversation.session_id) {
        return None;
    }
    let source = source_of(state, shell, distribution)?;
    let reported = conversation.config_dir.clone().filter(|folder| !folder.is_empty());
    let path = match source.runtime {
        Runtime::Native => {
            let folder = match reported {
                Some(folder) => folder,
                None => default_folder("agy", Runtime::Native, None)?.1.to_string_lossy().into_owned(),
            };
            transcript_path(&folder, &conversation.session_id, std::path::MAIN_SEPARATOR).map(PathBuf::from)
        }
        Runtime::Wsl => {
            let (_, mapping) = wsl::mapping_of(source.wsl_distribution.as_deref())?;
            let folder = match reported.filter(|folder| folder.starts_with('/')) {
                Some(folder) => folder,
                None => default_folder("agy", Runtime::Wsl, source.wsl_distribution.as_deref())?.0,
            };
            let inside = transcript_path(&folder, &conversation.session_id, '/')?;
            mapping.to_local(&inside).map(PathBuf::from)
        }
    }?;
    assert_plain_path(&path, false).ok()?;
    path.is_file().then_some(path)
}

/// 터미널의 마지막 질문과 답을 읽을 기록 파일. Claude와 Antigravity만 있고, 그 밖의 도구이거나 파일을 못 찾으면 None이다.
pub fn turns_source_of(
    state: &TerminalState,
    shell: &str,
    distribution: Option<&str>,
) -> Option<TurnsSource> {
    transcript_of(state, shell, distribution)
        .map(TurnsSource::Claude)
        .or_else(|| agy_transcript_of(state, shell, distribution).map(TurnsSource::Agy))
}

// 이 컴퓨터 계정의 폴더가 `/`로 시작하는 환경에서만 맞는 값을 확인한다.
#[cfg(all(test, unix))]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::accounts::store::add;
    use crate::test_support::TempHome;
    use paddock_core::account_profile::NewAccount;
    use paddock_core::agent_account::Scope;

    fn origin(folder: &str) -> Origin {
        Origin {
            name: "api".to_string(),
            account_name: "Claude \u{b7} Default".to_string(),
            folder: folder.to_string(),
            runtime: Runtime::Native,
            distribution: None,
            provider: Some("claude".to_string()),
            scope: Some(Scope::provider("claude")),
            source: None,
        }
    }

    #[test]
    fn test_default_clis_are_listed_when_their_folder_exists_but_never_open_a_new_terminal() {
        let home = TempHome::new();
        std::fs::create_dir(home.dir.path().join(".codex")).unwrap();
        let store = AnotherAiStore::at(home.dir.path().join("native"));
        let read = read_start(&origin("/repo"), &store);
        let names: Vec<&str> = read.accounts.iter().map(|account| account.name.as_str()).collect();
        assert_eq!(names, ["Claude \u{b7} Default", "Codex \u{b7} Default"]);
        assert!(read.accounts.iter().all(|account| account.open == Err(NO_NEW_TERMINAL.to_string())));
        assert_eq!(read.picks, SharePicks::default());
    }

    #[test]
    fn test_a_registered_account_opens_where_the_terminal_can_be_created() {
        let home = TempHome::new();
        add(&NewAccount { provider: "claude", label: None, runtime: Runtime::Native, wsl_distribution: None }).unwrap();
        let store = AnotherAiStore::at(home.dir.path().join("native"));
        let folder = home.dir.path().to_string_lossy().into_owned();
        let read = read_start(&Origin { scope: None, provider: None, ..origin(&folder) }, &store);
        assert_eq!(read.accounts.len(), 1);
        assert_eq!(read.accounts[0].name, "Claude \u{b7} Claude 1");
        assert_eq!(read.accounts[0].open, Ok(()));
        // 폴더가 없으면 계정 터미널을 만들 때와 같은 이유로 못 연다.
        let missing = home.dir.path().join("nope").to_string_lossy().into_owned();
        let read = read_start(&Origin { scope: None, provider: None, ..origin(&missing) }, &store);
        assert_eq!(
            read.accounts[0].open.as_ref().unwrap_err(),
            "The current folder is unavailable. Open an existing folder and try the account again."
        );
    }

    const CLAUDE_OLD: &str = "223e4567-e89b-42d3-a456-426614174001";
    const CLAUDE_NEW: &str = "323e4567-e89b-42d3-a456-426614174002";

    fn claude_conversation() -> Conversation {
        Conversation {
            provider: "claude".to_string(),
            session_id: CLAUDE_OLD.to_string(),
            cwd: "/repo".to_string(),
            config_dir: None,
            pid: 4242,
            start_mark: None,
        }
    }

    fn write_record(
        folder: &Path,
        pid: u32,
        body: serde_json::Value,
    ) {
        let path = folder.join("sessions").join(format!("{pid}.json"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body.to_string()).unwrap();
    }

    #[test]
    fn test_the_current_claude_conversation_comes_from_the_sessions_record_not_the_remembered_one() {
        let dir = tempfile::tempdir().unwrap();
        let folder = ConfigFolder::native(&dir.path().to_string_lossy());
        // 기록이 없으면 데몬이 알려 준 대화 그대로다.
        assert_eq!(live_conversation(&claude_conversation(), &folder), claude_conversation());
        // /clear나 /resume 뒤에는 기록의 대화 ID가 바뀐다.
        write_record(
            dir.path(),
            4242,
            serde_json::json!({"pid": 4242, "sessionId": CLAUDE_NEW, "kind": "interactive", "cwd": "/repo/sub"}),
        );
        let live = live_conversation(&claude_conversation(), &folder);
        assert_eq!((live.session_id.as_str(), live.cwd.as_str()), (CLAUDE_NEW, "/repo/sub"));
        assert_eq!((live.pid, live.provider.as_str()), (4242, "claude"));
    }

    #[test]
    fn test_a_sessions_record_of_another_process_or_kind_or_a_broken_one_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let folder = ConfigFolder::native(&dir.path().to_string_lossy());
        let table = [
            serde_json::json!({"pid": 7, "sessionId": CLAUDE_NEW, "kind": "interactive"}),
            serde_json::json!({"pid": 4242, "sessionId": CLAUDE_NEW, "kind": "sdk"}),
            serde_json::json!({"pid": 4242, "sessionId": "../../etc", "kind": "interactive"}),
            serde_json::json!({"pid": 4242, "kind": "interactive"}),
        ];
        for record in table {
            write_record(dir.path(), 4242, record.clone());
            assert_eq!(live_conversation(&claude_conversation(), &folder), claude_conversation(), "{record}");
        }
        let path = dir.path().join("sessions").join("4242.json");
        std::fs::write(&path, "{broken").unwrap();
        assert_eq!(live_conversation(&claude_conversation(), &folder), claude_conversation());
        // 링크로 바뀐 기록은 따라가지 않는다.
        std::fs::remove_file(&path).unwrap();
        let target = dir.path().join("elsewhere.json");
        std::fs::write(
            &target,
            serde_json::json!({"pid": 4242, "sessionId": CLAUDE_NEW, "kind": "interactive"}).to_string(),
        )
        .unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert_eq!(live_conversation(&claude_conversation(), &folder), claude_conversation());
    }

    const AGY_ID: &str = "123e4567-e89b-42d3-a456-426614174000";

    fn agy_state(
        provider: &str,
        session_id: &str,
        config_dir: Option<&str>,
    ) -> TerminalState {
        TerminalState {
            id: 1,
            cwd: Some("/repo".to_string()),
            program: Some(provider.to_string()),
            is_agent: true,
            activity: None,
            finished: false,
            account: None,
            conversation: Some(paddock_protocol::message::Conversation {
                provider: provider.to_string(),
                session_id: session_id.to_string(),
                cwd: "/repo".to_string(),
                config_dir: config_dir.map(str::to_string),
                pid: 1,
                start_mark: None,
            }),
            signal: None,
        }
    }

    fn write_agy_transcript(gemini_dir: &Path) -> PathBuf {
        let path =
            gemini_dir.join("antigravity-cli/brain").join(AGY_ID).join(".system_generated/logs/transcript_full.jsonl");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{}\n").unwrap();
        path
    }

    #[test]
    fn test_the_agy_transcript_is_found_in_the_reported_folder_or_the_default_one() {
        let home = TempHome::new();
        let reported = home.dir.path().join("account-folder");
        let in_reported = write_agy_transcript(&reported);
        let state = agy_state("agy", AGY_ID, Some(&reported.to_string_lossy()));
        assert_eq!(agy_transcript_of(&state, "bash", None), Some(in_reported.clone()));
        assert_eq!(turns_source_of(&state, "bash", None), Some(TurnsSource::Agy(in_reported)));
        let in_default = write_agy_transcript(&home.dir.path().join(".gemini"));
        assert_eq!(agy_transcript_of(&agy_state("agy", AGY_ID, None), "bash", None), Some(in_default));
    }

    #[test]
    fn test_no_agy_transcript_for_other_tools_unsafe_ids_missing_files_or_links() {
        let home = TempHome::new();
        let folder = home.dir.path().join(".gemini");
        let real = write_agy_transcript(&folder);
        assert_eq!(agy_transcript_of(&agy_state("claude", AGY_ID, None), "bash", None), None);
        assert_eq!(agy_transcript_of(&agy_state("agy", "../../etc", None), "bash", None), None);
        let other_id = "123e4567-e89b-42d3-a456-426614174999";
        assert_eq!(agy_transcript_of(&agy_state("agy", other_id, None), "bash", None), None);
        // 기록 파일이 링크로 바뀌었으면 따라가지 않는다.
        std::fs::remove_file(&real).unwrap();
        let target = home.dir.path().join("elsewhere.jsonl");
        std::fs::write(&target, "{}\n").unwrap();
        std::os::unix::fs::symlink(&target, &real).unwrap();
        assert_eq!(agy_transcript_of(&agy_state("agy", AGY_ID, None), "bash", None), None);
        let mut no_conversation = agy_state("agy", AGY_ID, None);
        no_conversation.conversation = None;
        assert_eq!(agy_transcript_of(&no_conversation, "bash", None), None);
    }
}
