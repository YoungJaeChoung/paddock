//! 보낸 글을 어느 터미널에 언제 어떻게 놓을지 정하는 판정 넷: 쉬는 중인가, 스스로 붙여도 되는가, 보낼 터미널은 어디인가, 넘기는 방식은 무엇인가.
//!
//! 화면과 프로세스를 모른다. 앱이 터미널 상태를 `AgentNow`로 옮겨 담아 넘긴다.
use crate::account_session::{SwitchSource, check_continue};
use crate::agent_account::{AccountProfile, Scope};
use crate::agent_model::{ActivityState, StatusState};
use crate::usage_scopes::scope_key;

/// 터미널 하나가 지금 알리는 에이전트 상태. 터미널 상태에서 필요한 칸만 옮긴 값이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentNow<'a> {
    /// 앞쪽 프로그램이 에이전트다.
    pub is_agent: bool,
    /// 앞쪽 프로그램 이름(`claude`·`codex`·`agy`). 모르면 None.
    pub program: Option<&'a str>,
    /// 에이전트가 직접 알린 상태. 알린 적이 없으면 None.
    pub signal: Option<StatusState>,
    /// 입력·출력으로 추정한 상태.
    pub activity: Option<ActivityState>,
}

impl AgentNow<'_> {
    /// 거둔 신호(`Clear`)는 알린 적이 없는 것과 같다.
    fn reported(&self) -> Option<StatusState> {
        self.signal.filter(|state| *state != StatusState::Clear)
    }
}

/// 스스로 붙이지 않고 들고 있는 이유. 상태 줄이 이 이유로 글을 고른다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hold {
    /// 앞쪽이 아직 에이전트가 아니다(막 열려 도구를 띄우는 중).
    Starting,
    /// 다른 도구가 떠 있다.
    OtherProgram,
    /// 에이전트가 일하는 중이다.
    Working,
    /// 에이전트가 사용자의 허락이나 답을 기다린다.
    NeedsInput,
    /// 신호가 없거나 오류라 언제 입력을 받을지 알 수 없다.
    CannotTell,
    /// 새로 연 Claude 터미널이라 폴더 신뢰 창이 먼저 떠 있을 수 있다.
    NewClaudeTerminal,
    /// 터미널이 붙여넣기 감싸기를 쓰지 않아 여러 줄 글이 줄마다 실행된다.
    NotWrapped,
    /// 사용자가 그 터미널을 보고 있지 않다.
    NotWatched,
}

/// 들고 있던 글을 지금 붙여도 되는가.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteDecision {
    PasteNow,
    Hold(Hold),
}

/// 보낼 터미널 후보 하나.
#[derive(Clone, Copy, Debug)]
pub struct Candidate<'a> {
    pub id: u32,
    /// 그 터미널이 쓰는 계정 범위. 모르면 None.
    pub account: Option<&'a Scope>,
    pub now: AgentNow<'a>,
    /// 그 터미널에 붙이려고 들고 있는 글이 이미 있다.
    pub has_held_text: bool,
    /// 그 터미널이 계정을 바꾸는 중이다.
    pub is_switching: bool,
}

/// 계정을 넘기는 방식.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoverWay {
    /// 같은 대화를 다른 계정으로 이어 연다.
    Continue,
    /// 최근 대화와 코드 변경을 글로 붙인다.
    Text,
}

/// 터미널이 쉬는 중인가: 에이전트이고, 알린 상태가 `idle`·`done`·`error`이거나, 알린 적이 없고 추정이 `Quiet`다.
///
/// 보낼 터미널을 고를 때 쓴다. 쉬는 중이어도 스스로 붙여도 되는 것은 아니다(`paste_decision`이 따로 정한다):
/// 추정 `Quiet`는 권한 묻기 창과 구분되지 않는다.
///
/// Examples
/// --------
/// | 알린 상태           | 추정    | 결과   |
/// |---------------------|---------|--------|
/// | `idle`·`done`·`error` | 아무거나 | 쉼     |
/// | `working`·`blocked`   | 아무거나 | 아님   |
/// | 없음(거둔 것 포함)  | `Quiet` | 쉼     |
/// | 없음                | 그 밖   | 아님   |
pub fn is_resting(state: &AgentNow) -> bool {
    let is_quiet = match state.reported() {
        Some(StatusState::Idle | StatusState::Done | StatusState::Error) => true,
        Some(_) => false,
        None => state.activity == Some(ActivityState::Quiet),
    };
    state.is_agent && is_quiet
}

/// 들고 있던 글을 스스로 붙여도 되는가. 붙이면 안 되는 첫 이유를 `Hold`로 돌려준다.
///
/// 붙여도 되는 때는 알린 상태가 `idle`·`done`이고, 붙여넣기 감싸기가 켜져 있고, 사용자가 그 터미널을 보고 있을 때뿐이다.
/// 알린 상태가 없으면 추정만으로는 권한 묻기 창과 입력 대기를 가를 수 없어 붙이지 않는다.
/// Claude는 새로 연 터미널이면 폴더 신뢰 창이 `idle` 신호보다 먼저 떠 있을 수 있어 단추로만 붙인다.
/// 단추를 눌러 붙일 때는 `NotWrapped`만 거부하고 나머지는 사용자가 화면을 보고 정한다(부르는 쪽의 몫).
///
/// Examples
/// --------
/// | 상황                                         | 결과                      |
/// |----------------------------------------------|---------------------------|
/// | 앞쪽이 에이전트가 아님                       | `Hold(Starting)`          |
/// | 다른 도구                                    | `Hold(OtherProgram)`      |
/// | 알린 상태 `working`                          | `Hold(Working)`           |
/// | 알린 상태 `blocked`                          | `Hold(NeedsInput)`        |
/// | 알린 상태 없음·`error`                       | `Hold(CannotTell)`        |
/// | 새로 연 Claude 터미널                        | `Hold(NewClaudeTerminal)` |
/// | 감싸기 꺼짐                                  | `Hold(NotWrapped)`        |
/// | 보고 있지 않음                               | `Hold(NotWatched)`        |
/// | `idle`·`done` + 감싸기 켜짐 + 보는 중         | `PasteNow`                |
pub fn paste_decision(
    state: &AgentNow,
    provider: &str,
    is_watched: bool,
    is_paste_wrapped: bool,
    is_new_terminal: bool,
) -> PasteDecision {
    let hold = if !state.is_agent {
        Some(Hold::Starting)
    } else if state.program != Some(provider) {
        Some(Hold::OtherProgram)
    } else {
        match state.reported() {
            Some(StatusState::Working) => Some(Hold::Working),
            Some(StatusState::Blocked) => Some(Hold::NeedsInput),
            Some(StatusState::Idle | StatusState::Done) if provider == "claude" && is_new_terminal => {
                Some(Hold::NewClaudeTerminal)
            }
            Some(StatusState::Idle | StatusState::Done) if !is_paste_wrapped => Some(Hold::NotWrapped),
            Some(StatusState::Idle | StatusState::Done) if !is_watched => Some(Hold::NotWatched),
            Some(StatusState::Idle | StatusState::Done) => None,
            _ => Some(Hold::CannotTell),
        }
    };
    hold.map_or(PasteDecision::PasteNow, PasteDecision::Hold)
}

/// 글을 보낼 기존 터미널: 후보 중 `provider`가 떠 있고 그 계정이며 쉬는 중이고, 들고 있는 글이 없고, 계정을 바꾸는 중이 아닌 첫 터미널.
///
/// `origin`(글이 나온 터미널)은 뺀다. 없으면 None이고 부르는 쪽이 새 터미널을 연다. 같은 계정인지는 `scope_key`로 가른다.
/// `account`가 None이면 계정 범위를 모르는 터미널과 맞는다.
pub fn find_target(
    candidates: &[Candidate],
    provider: &str,
    account: Option<&Scope>,
    origin: u32,
) -> Option<u32> {
    let wanted = account.map(scope_key);
    candidates
        .iter()
        .find(|candidate| {
            candidate.id != origin
                && candidate.account.map(scope_key) == wanted
                && candidate.now.program == Some(provider)
                && is_resting(&candidate.now)
                && !candidate.has_held_text
                && !candidate.is_switching
        })
        .map(|candidate| candidate.id)
}

/// 계정을 넘기는 방식. 같은 도구·같은 환경의 다른 계정이고 이어 갈 대화를 알면 `Continue`, 그 밖은 `Text`다.
///
/// 판정은 계정 고르기 메뉴의 `Continue with`와 같은 규칙(`check_continue`)을 쓴다. Codex의 다른 계정과
/// 다른 환경의 같은 도구(WSL과 Windows, 다른 배포판)는 `Text`가 된다.
///
/// Examples
/// --------
/// | 원래 → 대상                         | 대화를 앎 | 결과       |
/// |-------------------------------------|-----------|------------|
/// | Claude A → Claude B (같은 환경)     | 예        | `Continue` |
/// | Claude A → Claude B (같은 환경)     | 아니오    | `Text`     |
/// | Claude B → Claude B                 | 예        | `Text`     |
/// | Codex A → Codex B                   | 예        | `Text`     |
/// | Claude(WSL) → Claude(Windows)       | 예        | `Text`     |
pub fn handover_way(
    source: &SwitchSource,
    target: &AccountProfile,
    has_conversation: bool,
) -> HandoverWay {
    if has_conversation && check_continue(source, target).is_ok() { HandoverWay::Continue } else { HandoverWay::Text }
}

/// 폴더 경로를 비교하기 좋게 다듬는다: 앞뒤 공백과 끝 구분자(`/`·`\`)를 떼고, Windows 드라이브 경로는 구분자를 `/`로 맞춘 소문자로 만든다.
fn normalized_folder(path: &str) -> String {
    let trimmed = path.trim();
    let bytes = trimmed.as_bytes();
    let is_windows_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    let unified = if is_windows_drive { trimmed.replace('\\', "/").to_ascii_lowercase() } else { trimmed.to_string() };
    let without_trailing = unified.trim_end_matches('/');
    if without_trailing.is_empty() && unified.starts_with('/') {
        "/".to_string()
    } else if is_windows_drive && without_trailing.len() == 2 {
        format!("{without_trailing}/")
    } else {
        without_trailing.to_string()
    }
}

/// Claude의 `.claude.json` 본문에 `folder`의 폴더 신뢰가 이미 수락(`hasTrustDialogAccepted: true`)돼 있는지 본다.
/// JSON이 깨졌거나 해당 폴더가 없거나 거짓이면 false다.
///
/// Examples
/// --------
/// | `.claude.json` `projects` | folder | 결과 |
/// |---|---|---|
/// | `{"/repo": {"hasTrustDialogAccepted": true}}` | `/repo/` | 참 |
/// | `{"/repo": {"hasTrustDialogAccepted": false}}` | `/repo` | 거짓 |
/// | `{"C:\\Work": {"hasTrustDialogAccepted": true}}` | `c:/work/` | 참 |
/// | `{}` | `/repo` | 거짓 |
pub fn is_claude_folder_trusted(
    claude_json: &str,
    folder: &str,
) -> bool {
    let target = normalized_folder(folder);
    if target.is_empty() {
        return false;
    }
    let Ok(root) = serde_json::from_str::<serde_json::Value>(claude_json) else {
        return false;
    };
    let Some(projects) = root.get("projects").and_then(serde_json::Value::as_object) else {
        return false;
    };
    projects.iter().any(|(path, entry)| {
        normalized_folder(path) == target
            && entry.get("hasTrustDialogAccepted").and_then(serde_json::Value::as_bool) == Some(true)
    })
}

/// 브래킷 붙여넣기를 보낸 뒤 Enter(`\r`)를 따로 보내기 전 기다릴 시간(ms).
/// TUI 입력창이 본문 붙여넣기를 처리한 뒤에 Enter를 받도록 본문 크기에 맞춰 조금 늘리고 상한을 둔다.
///
/// Examples
/// --------
/// | 본문 바이트 | 기다림(ms) |
/// |---|---|
/// | `0` | `150` |
/// | `16_384` | `200` |
/// | `200_000` | `500` |
pub fn auto_enter_delay_ms(byte_len: usize) -> u64 {
    let extra = (byte_len as u64 / 16_384).saturating_mul(50);
    150u64.saturating_add(extra).min(500)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_account::Runtime;

    fn now<'a>(
        program: &'a str,
        signal: Option<StatusState>,
        activity: Option<ActivityState>,
    ) -> AgentNow<'a> {
        AgentNow { is_agent: true, program: Some(program), signal, activity }
    }

    #[test]
    fn resting_follows_the_signal_and_falls_back_to_a_quiet_estimate() {
        let quiet = Some(ActivityState::Quiet);
        let busy = Some(ActivityState::Working);
        let table = [
            (now("claude", Some(StatusState::Idle), busy), true),
            (now("claude", Some(StatusState::Done), busy), true),
            (now("claude", Some(StatusState::Error), busy), true),
            (now("claude", Some(StatusState::Working), quiet), false),
            (now("claude", Some(StatusState::Blocked), quiet), false),
            (now("codex", None, quiet), true),
            (now("codex", None, busy), false),
            (now("codex", None, Some(ActivityState::Waiting)), false),
            (now("codex", None, Some(ActivityState::Unknown)), false),
            (now("codex", None, None), false),
            // 거둔 신호는 알린 적이 없는 것과 같다.
            (now("codex", Some(StatusState::Clear), quiet), true),
            (AgentNow { is_agent: false, program: Some("bash"), signal: None, activity: quiet }, false),
        ];
        for (state, expected) in table {
            assert_eq!(is_resting(&state), expected, "{state:?}");
        }
    }

    fn decide(
        state: AgentNow,
        provider: &str,
        is_watched: bool,
        is_paste_wrapped: bool,
        is_new_terminal: bool,
    ) -> PasteDecision {
        paste_decision(&state, provider, is_watched, is_paste_wrapped, is_new_terminal)
    }

    #[test]
    fn the_paste_decision_table() {
        let idle = now("claude", Some(StatusState::Idle), None);
        let hold = PasteDecision::Hold;
        let not_agent = AgentNow { is_agent: false, program: Some("bash"), signal: None, activity: None };
        let table = [
            (decide(not_agent, "claude", true, true, false), hold(Hold::Starting)),
            (
                decide(now("codex", Some(StatusState::Idle), None), "claude", true, true, false),
                hold(Hold::OtherProgram),
            ),
            (decide(now("claude", Some(StatusState::Working), None), "claude", true, true, false), hold(Hold::Working)),
            (
                decide(now("claude", Some(StatusState::Blocked), None), "claude", true, true, false),
                hold(Hold::NeedsInput),
            ),
            (
                decide(now("claude", None, Some(ActivityState::Quiet)), "claude", true, true, false),
                hold(Hold::CannotTell),
            ),
            (
                decide(now("claude", Some(StatusState::Error), None), "claude", true, true, false),
                hold(Hold::CannotTell),
            ),
            (decide(idle, "claude", true, false, false), hold(Hold::NotWrapped)),
            (decide(idle, "claude", false, true, false), hold(Hold::NotWatched)),
            (decide(idle, "claude", true, true, true), hold(Hold::NewClaudeTerminal)),
            (decide(idle, "claude", true, true, false), PasteDecision::PasteNow),
            (decide(now("agy", Some(StatusState::Done), None), "agy", true, true, true), PasteDecision::PasteNow),
        ];
        for (got, expected) in table {
            assert_eq!(got, expected);
        }
    }

    fn account(id: &str) -> Scope {
        Scope::of_profile(&AccountProfile {
            id: id.into(),
            provider: "claude".into(),
            label: id.into(),
            runtime: Runtime::Native,
            wsl_distribution: None,
        })
    }

    fn candidate<'a>(
        id: u32,
        account: Option<&'a Scope>,
        now: AgentNow<'a>,
    ) -> Candidate<'a> {
        Candidate { id, account, now, has_held_text: false, is_switching: false }
    }

    #[test]
    fn the_target_is_the_first_resting_terminal_of_that_account_except_the_origin_and_busy_ones() {
        let main = account("main");
        let other = account("other");
        let resting = now("claude", Some(StatusState::Idle), None);
        let held = Candidate { has_held_text: true, ..candidate(4, Some(&main), resting) };
        let switching = Candidate { is_switching: true, ..candidate(5, Some(&main), resting) };
        let candidates = [
            candidate(1, Some(&other), resting),
            candidate(2, Some(&main), resting),
            candidate(3, Some(&main), resting),
            held,
            switching,
        ];
        assert_eq!(find_target(&candidates, "claude", Some(&main), 9), Some(2));
        // 원래 터미널은 후보가 아니다.
        assert_eq!(find_target(&candidates, "claude", Some(&main), 2), Some(3));
        // 글을 들고 있거나 계정을 바꾸는 터미널은 뺀다.
        assert_eq!(find_target(&candidates[3..], "claude", Some(&main), 9), None);
        // 다른 도구가 떠 있는 터미널은 뺀다.
        assert_eq!(find_target(&candidates, "codex", Some(&main), 9), None);
        // 기본 CLI(등록 안 된 계정)는 계정 없는 터미널과 맞는다.
        let plain = candidate(6, None, resting);
        assert_eq!(find_target(&[candidate(1, Some(&main), resting), plain], "claude", None, 9), Some(6));
    }

    #[test]
    fn the_target_is_none_while_every_matching_terminal_works() {
        let main = account("main");
        let working = now("claude", Some(StatusState::Working), None);
        let blocked = now("claude", Some(StatusState::Blocked), None);
        let candidates = [candidate(1, Some(&main), working), candidate(2, Some(&main), blocked)];
        assert_eq!(find_target(&candidates, "claude", Some(&main), 9), None);
        assert_eq!(find_target(&[], "claude", Some(&main), 9), None);
    }

    fn profile(
        id: &str,
        provider: &str,
        runtime: Runtime,
        distribution: Option<&str>,
    ) -> AccountProfile {
        AccountProfile {
            id: id.into(),
            provider: provider.into(),
            label: id.into(),
            runtime,
            wsl_distribution: distribution.map(str::to_string),
        }
    }

    fn source(
        provider: &str,
        runtime: Runtime,
        distribution: Option<&str>,
        id: &str,
    ) -> SwitchSource {
        SwitchSource {
            provider: provider.into(),
            runtime,
            wsl_distribution: distribution.map(str::to_string),
            account_id: Some(id.into()),
        }
    }

    #[test]
    fn the_handover_way_continues_only_for_another_account_of_the_same_environment_with_a_known_conversation() {
        let claude_b = profile("b", "claude", Runtime::Native, None);
        let table = [
            (source("claude", Runtime::Native, None, "a"), &claude_b, true, HandoverWay::Continue),
            // 대화를 모르면 글로 넘긴다.
            (source("claude", Runtime::Native, None, "a"), &claude_b, false, HandoverWay::Text),
            // 같은 계정은 이어 갈 수 없다.
            (source("claude", Runtime::Native, None, "b"), &claude_b, true, HandoverWay::Text),
            // 다른 환경(WSL과 Windows)은 글이다.
            (source("claude", Runtime::Wsl, Some("Ubuntu"), "a"), &claude_b, true, HandoverWay::Text),
        ];
        for (from, to, has_conversation, expected) in table {
            assert_eq!(handover_way(&from, to, has_conversation), expected);
        }
        let codex_b = profile("b", "codex", Runtime::Native, None);
        assert_eq!(handover_way(&source("codex", Runtime::Native, None, "a"), &codex_b, true), HandoverWay::Text);
        // 다른 배포판의 같은 도구도 글이다.
        let wsl_other = profile("b", "agy", Runtime::Wsl, Some("Debian"));
        assert_eq!(
            handover_way(&source("agy", Runtime::Wsl, Some("Ubuntu"), "a"), &wsl_other, true),
            HandoverWay::Text
        );
    }

    #[test]
    fn claude_folder_trust_checks_normalized_project_entries() {
        let json = r#"{
            "projects": {
                "/Users/me/repo": {"hasTrustDialogAccepted": true},
                "/Users/me/untrusted": {"hasTrustDialogAccepted": false},
                "C:\\Work\\App\\": {"hasTrustDialogAccepted": true}
            }
        }"#;
        assert!(is_claude_folder_trusted(json, "/Users/me/repo"));
        assert!(is_claude_folder_trusted(json, "/Users/me/repo/"));
        assert!(!is_claude_folder_trusted(json, "/Users/me/untrusted"));
        assert!(!is_claude_folder_trusted(json, "/Users/me/other"));
        assert!(is_claude_folder_trusted(json, "c:/work/app"));
        assert!(!is_claude_folder_trusted("{broken", "/Users/me/repo"));
        assert!(!is_claude_folder_trusted(json, ""));
    }

    #[test]
    fn auto_enter_delay_scales_with_size_and_caps_at_half_a_second() {
        assert_eq!(auto_enter_delay_ms(0), 150);
        assert_eq!(auto_enter_delay_ms(16_384), 200);
        assert_eq!(auto_enter_delay_ms(32_768), 250);
        assert_eq!(auto_enter_delay_ms(200_000), 500);
    }
}
