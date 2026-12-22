//! 창이 열릴 때 파일에서 읽는 것: 보낼 곳으로 올릴 계정, 지난 기억, 원래 터미널과 대상 터미널의 대화 기록 위치.
//!
//! 파일을 읽고 `wsl.exe`를 띄울 수 있어 모두 작업 스레드에서 부른다.
use std::path::PathBuf;

use paddock_core::agent_account::Runtime;
use paddock_core::agent_provider::{FolderBy, Providers};
use paddock_core::agent_resume::{AgentResume, claude_session_from_text, is_session_id};
use paddock_core::another_ai::agy_transcript::transcript_path;
use paddock_core::another_ai::placement::is_claude_folder_trusted;
use paddock_core::another_ai::share_picks::SharePicks;
use paddock_core::paste_paths::to_wsl_path;
use paddock_protocol::message::{Conversation, TerminalState};
use paddock_protocol::shared_config::native_profile_directory;

use super::context::TurnsSource;
use super::dialog_model::{Account, Listed, Origin, account_names, list_accounts};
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
/// `.claude.json`을 읽을 최대 크기(32 MiB). 로그인 읽기와 같다.
const MAX_CLAUDE_JSON_BYTES: u64 = 32 * 1024 * 1024;
/// Codex rollout 파일을 찾을 때 최근 며칠치 날짜 폴더까지 볼지.
const N_MAX_CODEX_DAY_DIRS: usize = 60;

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
            let is_folder_trusted = claude_folder_trusted(&listed, &origin.folder);
            Account { listed, name, open, is_folder_trusted }
        })
        .collect();
    StartRead { accounts, picks: store.load_share_picks() }
}

/// Claude 계정의 `.claude.json`에 `folder`가 이미 신뢰된 폴더로 기록돼 있는지 본다.
/// 다른 도구이거나 폴더를 모르거나 파일이 없거나 너무 크면 false다.
fn claude_folder_trusted(
    listed: &Listed,
    folder: &str,
) -> bool {
    if listed.scope.provider != "claude" || folder.is_empty() {
        return false;
    }
    let (file, target_folder) = match listed.runtime {
        Runtime::Native => {
            let dir = match &listed.scope.profile {
                Some(profile) => PathBuf::from(native_profile_directory(profile)),
                None => match default_folder("claude", Runtime::Native, None) {
                    Some((_, local)) => local,
                    None => return false,
                },
            };
            (dir.join(".claude.json"), folder.to_string())
        }
        Runtime::Wsl => {
            let Some((_, mapping)) = wsl::mapping_of(listed.distribution.as_deref()) else { return false };
            let linux_dir = match &listed.scope.profile {
                Some(profile) => format!(
                    "{}/.paddock/agent-profiles/{}/{}",
                    mapping.linux_home.trim_end_matches('/'),
                    profile.id,
                    profile.provider
                ),
                None => format!("{}/.claude", mapping.linux_home.trim_end_matches('/')),
            };
            let Some(local) = mapping.to_local(&format!("{linux_dir}/.claude.json")) else { return false };
            (PathBuf::from(local), to_wsl_path(folder))
        }
    };
    if assert_plain_path(&file, false).is_err() {
        return false;
    }
    let Ok(metadata) = std::fs::metadata(&file) else { return false };
    if !metadata.is_file() || metadata.len() > MAX_CLAUDE_JSON_BYTES {
        return false;
    }
    std::fs::read_to_string(&file).ok().is_some_and(|text| is_claude_folder_trusted(&text, &target_folder))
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

/// `<codex_home>/sessions/YYYY/MM/DD` 아래에서 `session_id`에 맞는 `rollout-*-<session_id>.jsonl`을 최신 날짜부터 찾는다.
fn find_codex_rollout(
    codex_home: &std::path::Path,
    session_id: &str,
) -> Option<PathBuf> {
    let sessions = codex_home.join("sessions");
    let suffix = format!("-{session_id}.jsonl");
    let sorted_names = |dir: &std::path::Path| -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        names.sort_unstable();
        names.reverse();
        names
    };
    let mut checked_days = 0usize;
    for year in sorted_names(&sessions) {
        let year_dir = sessions.join(&year);
        if !year_dir.is_dir() {
            continue;
        }
        for month in sorted_names(&year_dir) {
            let month_dir = year_dir.join(&month);
            if !month_dir.is_dir() {
                continue;
            }
            for day in sorted_names(&month_dir) {
                let day_dir = month_dir.join(&day);
                if !day_dir.is_dir() {
                    continue;
                }
                checked_days += 1;
                for name in sorted_names(&day_dir) {
                    if name.starts_with("rollout-") && name.ends_with(&suffix) {
                        let path = day_dir.join(&name);
                        if assert_plain_path(&path, false).is_ok() && path.is_file() {
                            return Some(path);
                        }
                    }
                }
                if checked_days >= N_MAX_CODEX_DAY_DIRS {
                    return None;
                }
            }
        }
    }
    None
}

/// 터미널에서 이어 가는 Codex 대화의 rollout 기록 파일. 다른 도구이거나 대화를 모르거나 파일을 못 찾으면 None이다.
pub fn codex_transcript_of(
    state: &TerminalState,
    shell: &str,
    distribution: Option<&str>,
) -> Option<PathBuf> {
    let conversation = state.conversation.as_ref().filter(|conversation| conversation.provider == "codex")?;
    if !is_session_id(&conversation.session_id) {
        return None;
    }
    let source = source_of(state, shell, distribution)?;
    let profile = state.account.as_ref().and_then(|scope| scope.profile.as_ref());
    let reported = conversation.config_dir.clone().filter(|folder| !folder.is_empty());
    let codex_home = match source.runtime {
        Runtime::Native => reported
            .map(PathBuf::from)
            .or_else(|| profile.map(|profile| PathBuf::from(native_profile_directory(profile))))
            .or_else(|| default_folder("codex", Runtime::Native, None).map(|(_, local)| local))?,
        Runtime::Wsl => {
            let (_, mapping) = wsl::mapping_of(source.wsl_distribution.as_deref())?;
            let inside = reported
                .filter(|folder| folder.starts_with('/'))
                .or_else(|| {
                    profile.map(|profile| {
                        format!(
                            "{}/.paddock/agent-profiles/{}/{}",
                            mapping.linux_home.trim_end_matches('/'),
                            profile.id,
                            profile.provider
                        )
                    })
                })
                .or_else(|| {
                    default_folder("codex", Runtime::Wsl, source.wsl_distribution.as_deref()).map(|(d, _)| d)
                })?;
            PathBuf::from(mapping.to_local(&inside)?)
        }
    };
    find_codex_rollout(&codex_home, &conversation.session_id)
}

/// 터미널의 마지막 질문과 답을 읽을 기록 파일. Claude·Antigravity·Codex를 지원하고 파일을 못 찾으면 None이다.
pub fn turns_source_of(
    state: &TerminalState,
    shell: &str,
    distribution: Option<&str>,
) -> Option<TurnsSource> {
    transcript_of(state, shell, distribution)
        .map(TurnsSource::Claude)
        .or_else(|| agy_transcript_of(state, shell, distribution).map(TurnsSource::Agy))
        .or_else(|| codex_transcript_of(state, shell, distribution).map(TurnsSource::Codex))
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

    const CODEX_ID: &str = "019b1234-5678-7abc-8def-1234567890ab";

    #[test]
    fn test_the_codex_transcript_is_found_by_session_id_and_skips_links() {
        let home = TempHome::new();
        let codex_home = home.dir.path().join("custom-codex");
        let path = codex_home.join("sessions/2026/12/22").join(format!("rollout-2026-12-22T01-02-03-{CODEX_ID}.jsonl"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{}\n").unwrap();
        let state = agy_state("codex", CODEX_ID, Some(&codex_home.to_string_lossy()));
        assert_eq!(codex_transcript_of(&state, "bash", None), Some(path.clone()));
        assert_eq!(turns_source_of(&state, "bash", None), Some(TurnsSource::Codex(path.clone())));
        // 기본 ~/.codex에서도 찾는다.
        let default_path = home
            .dir
            .path()
            .join(".codex/sessions/2026/12/22")
            .join(format!("rollout-2026-12-22T01-02-03-{CODEX_ID}.jsonl"));
        std::fs::create_dir_all(default_path.parent().unwrap()).unwrap();
        std::fs::write(&default_path, "{}\n").unwrap();
        assert_eq!(codex_transcript_of(&agy_state("codex", CODEX_ID, None), "bash", None), Some(default_path));
        // 링크는 따라가지 않는다.
        std::fs::remove_file(&path).unwrap();
        let target = home.dir.path().join("elsewhere.jsonl");
        std::fs::write(&target, "{}\n").unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert_eq!(codex_transcript_of(&state, "bash", None), None);
    }

    #[test]
    fn test_claude_folder_trust_reads_the_profiles_claude_json() {
        let home = TempHome::new();
        let profile = add(&NewAccount {
            provider: "claude",
            label: Some("Main"),
            runtime: Runtime::Native,
            wsl_distribution: None,
        })
        .unwrap();
        let profile_dir = PathBuf::from(native_profile_directory(&profile));
        std::fs::create_dir_all(&profile_dir).unwrap();
        let repo = home.dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let repo_str = repo.to_string_lossy().into_owned();
        let store = AnotherAiStore::at(home.dir.path().join("native"));
        // 신뢰 기록이 없으면 false다.
        let before = read_start(&Origin { scope: None, provider: None, ..origin(&repo_str) }, &store);
        assert!(!before.accounts[0].is_folder_trusted);
        // hasTrustDialogAccepted: true가 있으면 true다.
        std::fs::write(
            profile_dir.join(".claude.json"),
            serde_json::json!({"projects": {repo_str.clone(): {"hasTrustDialogAccepted": true}}}).to_string(),
        )
        .unwrap();
        let after = read_start(&Origin { scope: None, provider: None, ..origin(&repo_str) }, &store);
        assert!(after.accounts[0].is_folder_trusted);
    }
}
