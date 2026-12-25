//! Use another AI 창의 상태: 무엇을 누구에게 보낼지, 함께 넘길 것, 지금 보낼 수 있는지, 보낼 글.
//!
//! 파일·프로세스·화면을 모른다. 작업 스레드가 읽은 값(`read`)과 사용자의 누름을 받아 행과 시작 값(`Start`)을 만든다.
use paddock_core::account_session::SwitchSource;
use paddock_core::agent_account::{AccountProfile, Runtime, Scope, scope_name};
use paddock_core::agent_provider::Providers;
use paddock_core::another_ai::placement::{HandoverWay, handover_way};
use paddock_core::another_ai::prompt::{handover_prompt, opinion_prompt};
use paddock_core::another_ai::share_picks::SharePicks;
use paddock_core::another_ai::transcript::{Message, Speaker};
use paddock_core::another_ai::types::CheckKind;
use paddock_core::another_ai::views::Opinion;
use paddock_core::file_kind::{FileKind, kind_of};
use paddock_core::paste_paths::to_wsl_path;
use paddock_core::usage_scopes::scope_key;

use super::context::GitDiff;

/// 창에 보이는 글.
pub mod label {
    pub const READING_ACCOUNTS: &str = "Reading accounts\u{2026}";
    pub const READING_ANSWER: &str = "Reading the last answer\u{2026}";
    pub const READING_FOLDER: &str = "Reading the folder\u{2026}";
    pub const NO_ANSWER: &str = "No finished answer found. Select the answer in the terminal, then open this again.";
    pub const NO_QUESTION: &str = "Write a question";
    pub const NO_NEXT_STEP: &str = "Write what it should do next";
    pub const NO_TARGET: &str = "Choose where to send";
    /// 같은 대화를 다른 계정으로 이어 열 때 글 칸 자리에 보이는 글.
    pub const CONTINUES: &str = "This conversation continues as it is.";
    pub const CURRENT: &str = "Current";
    /// 새 터미널을 여는 동안 시작 단추 자리에 보이는 글.
    pub const OPENING: &str = "Opening a terminal\u{2026}";
    /// 붙여 넣은 그림을 파일로 저장하는 동안 보내지 못하는 이유.
    pub const SAVING_IMAGE: &str = "Saving the image\u{2026}";
    /// 폴더를 모르는 터미널에서 이어 열기가 아닌 보내기를 막는 이유.
    pub const NO_FOLDER: &str = "Paddock does not know this terminal's folder yet. Only Continue works now.";
}

/// 창에서 고르는 세 일. 일마다 글 칸의 이름과 기본 글, 보낼 곳을 보이는 방식이 다르다.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Task {
    /// 다른 AI에게 의견을 묻고 답을 원래 터미널로 돌려받는다.
    #[default]
    Opinion,
    /// 하던 일을 다른 AI나 다른 계정이 이어서 한다.
    Handover,
    /// 작업자 터미널을 멈추지 않고 뒤에서 주기적으로 이상 여부를 감수한다.
    AutoCheck,
}

impl Task {
    /// 맨 위 선택 카드의 제목.
    pub fn title(self) -> &'static str {
        match self {
            Self::Opinion => "Ask for an opinion",
            Self::Handover => "Hand over the work",
            Self::AutoCheck => "Auto-check",
        }
    }

    /// 선택 카드의 작은 글. `origin_tool`은 원래 터미널의 도구 이름이다.
    pub fn about(
        self,
        origin_tool: Option<&str>,
    ) -> String {
        match self {
            Self::Opinion => format!("The answer comes back to {}", origin_tool.unwrap_or("this terminal")),
            Self::Handover => "Another AI or account continues".to_string(),
            Self::AutoCheck => "Checks every 10m as you work \u{b7} flags issues in the tab bar".to_string(),
        }
    }

    /// 글 칸 위의 이름.
    pub fn text_label(self) -> &'static str {
        match self {
            Self::Opinion => "Question for the other AI",
            Self::Handover => "What should it do next?",
            Self::AutoCheck => "What to check (leave blank to pick from git diff)",
        }
    }

    /// 글 칸을 처음 채우는 글.
    pub fn default_text(self) -> &'static str {
        match self {
            Self::Opinion => CheckKind::DEFAULT_QUESTION,
            Self::Handover => "Continue this work from here.",
            Self::AutoCheck => "",
        }
    }

    /// 글 칸이 비었을 때 보내지 못하는 이유.
    fn blank_reason(self) -> &'static str {
        match self {
            Self::Opinion => label::NO_QUESTION,
            Self::Handover => label::NO_NEXT_STEP,
            Self::AutoCheck => "",
        }
    }
}

/// 이미 열려 있는 다른 AI 터미널 탭(원본 무영향 읽기 전용 Fork 대상).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenTab {
    pub terminal_id: u32,
    pub name: String,
    pub provider: String,
    pub account_label: String,
    pub is_resting: bool,
}

impl OpenTab {
    /// 목록과 선택에서 계정 키와 겹치지 않도록 쓰는 고유 키.
    pub fn key(&self) -> String {
        format!("open:{}", self.terminal_id)
    }
}

/// 창을 연 터미널.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    /// 터미널의 표시 이름.
    pub name: String,
    /// 인용 묶음의 `From …` 글: `도구 · 계정`. 모르면 터미널 이름이다.
    pub account_name: String,
    /// 작업 폴더(앱이 읽는 표기. WSL 폴더면 `\wsl.localhost…`).
    pub folder: String,
    pub runtime: Runtime,
    /// WSL 터미널의 배포판.
    pub distribution: Option<String>,
    /// 터미널에서 도는 에이전트의 도구와 계정.
    pub provider: Option<String>,
    pub scope: Option<Scope>,
    /// 이어 갈 대화의 출처. 대화를 모르면 None이라 일 넘기기는 늘 글로 넘긴다.
    pub source: Option<SwitchSource>,
}

/// 계정 목록에 올릴 계정과 그 실행 환경.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub scope: Scope,
    pub runtime: Runtime,
    pub distribution: Option<String>,
}

/// 보낼 곳으로 올린 계정.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub listed: Listed,
    /// 화면과 보내는 글에 보이는 이름. 목록 안에서 겹치지 않는다.
    pub name: String,
    /// 이 폴더에서 새 터미널을 열 수 있는가. 못 열면 그 이유 글이다. 기본 CLI는 새 터미널을 열지 못한다.
    pub open: Result<(), String>,
    /// Claude 계정이 현재 작업 폴더를 이미 신뢰했는지(`.claude.json`의 `hasTrustDialogAccepted`).
    pub is_folder_trusted: bool,
}

impl Account {
    /// 고르기 기억과 화면 행이 쓰는 키.
    pub fn key(&self) -> String {
        scope_key(&self.listed.scope)
    }

    /// 등록 계정이면 그 계정(없으면 기본 CLI).
    pub fn profile(&self) -> Option<&AccountProfile> {
        self.listed.scope.profile.as_ref()
    }
}

/// 실행 환경 글자(`This device`·`WSL · Ubuntu`).
fn environment_text(listed: &Listed) -> String {
    match (listed.runtime, listed.distribution.as_deref()) {
        (Runtime::Native, _) => "This device".to_string(),
        (Runtime::Wsl, Some(distribution)) => format!("WSL \u{b7} {distribution}"),
        (Runtime::Wsl, None) => "WSL".to_string(),
    }
}

fn same_distribution(
    left: Option<&str>,
    right: Option<&str>,
) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left.eq_ignore_ascii_case(right),
        (None, None) => true,
        _ => false,
    }
}

/// 보낼 곳에 올릴 계정과 순서를 정한다: 시작한 터미널의 계정, 같은 도구의 계정, 나머지 도구 순이다.
///
/// 등록 계정은 모두 넣고, 기본 CLI는 시작한 터미널의 환경 것만 `has_default`(설정 폴더가 있는가)가 참일 때 넣는다.
/// 터미널의 기본 CLI가 같은 환경의 등록 계정과 같은 로그인이면 등록 계정 한 행만 남긴다. 등록되지 않은 폴더로 연 계정은
/// 어느 계정인지 몰라 넣지 않는다.
pub fn list_accounts(
    profiles: &[AccountProfile],
    origin: &Origin,
    has_default: &dyn Fn(&str) -> bool,
) -> Vec<Listed> {
    let origin_scope = origin.scope.as_ref().filter(|scope| !scope.custom);
    let in_origin_environment = |profile: &AccountProfile| {
        profile.runtime == origin.runtime
            && (profile.runtime == Runtime::Native
                || same_distribution(profile.wsl_distribution.as_deref(), origin.distribution.as_deref()))
    };
    let linked = origin_scope
        .and_then(|scope| scope.linked.as_ref())
        .and_then(|linked| profiles.iter().find(|profile| profile.id == linked.id && in_origin_environment(profile)));
    // 터미널의 계정. 기본 CLI가 등록 계정과 같은 로그인이면 그 등록 계정이다.
    let first = linked.map(Scope::of_profile).or_else(|| origin_scope.cloned());
    let mut listed: Vec<Listed> = profiles
        .iter()
        .filter(|profile| Providers::find(&profile.provider).is_some())
        .map(|profile| Listed {
            scope: Scope::of_profile(profile),
            runtime: profile.runtime,
            distribution: profile.wsl_distribution.clone(),
        })
        .collect();
    for provider in Providers::IDS {
        let is_first = first.as_ref().is_some_and(|scope| scope.provider == provider && scope.profile.is_none());
        let is_linked = linked.is_some_and(|profile| profile.provider == provider);
        if is_first || (!is_linked && has_default(provider)) {
            let scope = if is_first { first.clone() } else { None };
            listed.push(Listed {
                scope: scope.unwrap_or_else(|| Scope::provider(provider)),
                runtime: origin.runtime,
                distribution: origin.distribution.clone(),
            });
        }
    }
    let first_key = first.as_ref().map(scope_key);
    listed.sort_by_key(|item| {
        (
            Some(scope_key(&item.scope)) != first_key,
            Some(item.scope.provider.as_str()) != origin.provider.as_deref(),
            Providers::IDS.iter().position(|id| *id == item.scope.provider),
        )
    });
    listed
}

/// 계정마다 겹치지 않는 이름(`Claude · Personal`)을 정한다.
///
/// 같은 이름이 둘이면 어느 계정인지 알 수 없다. 겹치면 실행 환경을, 그래도 겹치면 번호를 붙인다.
pub fn account_names(listed: &[Listed]) -> Vec<String> {
    let plain: Vec<String> = listed
        .iter()
        .map(|item| {
            let tool = Providers::find(&item.scope.provider).map_or("", |provider| provider.title);
            format!("{tool} \u{b7} {}", scope_name(Some(&item.scope)))
        })
        .collect();
    let same = |left: &str, right: &str| left.to_lowercase() == right.to_lowercase();
    let mut names: Vec<String> = Vec::new();
    for (item, name) in listed.iter().zip(&plain) {
        let is_shared = plain.iter().filter(|other| same(other, name)).count() > 1;
        let base = if is_shared { format!("{name} \u{b7} {}", environment_text(item)) } else { name.clone() };
        let mut unique = base.clone();
        let mut n_same = 1;
        while names.iter().any(|used| same(used, &unique)) {
            n_same += 1;
            unique = format!("{base} {n_same}");
        }
        names.push(unique);
    }
    names
}

/// 열린 보낼 곳 목록의 최대 높이: 고정값 `cap`이고, 창이 낮아 그 절반이 `cap`보다 작으면 창 높이의 절반이다(목록이 창 위로 나가지 않게 한다).
/// 길이는 모두 100% 배율의 px이다.
///
/// Examples
/// --------
/// | 창 높이 | cap | 결과 |
/// |---------|-----|------|
/// | 1000    | 264 | 264  |
/// | 400     | 264 | 200  |
pub fn list_max_height(
    window_height: f32,
    cap: f32,
) -> f32 {
    (window_height / 2.0).min(cap)
}

/// 도구 이름 앞에 붙는 관사까지 합친 글. 모음으로 시작하면 `an`이다.
///
/// Examples
/// --------
/// | 도구          | 결과                 |
/// |---------------|----------------------|
/// | `Antigravity` | `an Antigravity`     |
/// | `Codex`       | `a Codex`            |
fn with_article(tool: &str) -> String {
    let is_vowel = tool.chars().next().is_some_and(|first| "AEIOUaeiou".contains(first));
    format!("{} {tool}", if is_vowel { "an" } else { "a" })
}

/// 목록에서 뺄 행을 거른다. `rows`는 (행, 기본 CLI인가)이다.
///
/// 고를 수 없고 지금 계정도 아닌 기본 CLI 행은 열어 둘 터미널이 없다는 같은 안내만 늘어놓을 뿐이라 뺀다.
/// 단 고를 수 있는 행이 하나도 없으면 그 안내가 사용자가 할 일을 알려 주므로 모두 남긴다. 등록 계정은 못 고르는 상태여도 이유를 보이게 남긴다.
fn without_unusable_defaults(rows: Vec<(RowView, bool)>) -> Vec<RowView> {
    let has_pickable = rows.iter().any(|(row, _)| row.can_pick);
    rows.into_iter()
        .filter(|(row, is_default_cli)| !has_pickable || row.can_pick || row.is_current || !*is_default_cli)
        .map(|(row, _)| row)
        .collect()
}

/// 의견 목록의 순서: 도구 순서는 `rows`에 처음 나온 순서를 뒤집고(원래 도구가 맨 뒤), 도구 안에서는 `rows`의 순서(등록 순서)를 지키며,
/// 지금 계정은 전체의 맨 뒤다.
///
/// Examples
/// --------
/// | 들어온 순서(지금 계정이 앞)                          | 결과                                                  |
/// |------------------------------------------------------|-------------------------------------------------------|
/// | Claude Main(지금), Claude Second, Codex Main, Agy A  | Agy A, Codex Main, Claude Second, Claude Main(지금)   |
fn opinion_order(mut rows: Vec<RowView>) -> Vec<RowView> {
    let mut providers: Vec<String> = Vec::new();
    for row in &rows {
        if !providers.contains(&row.provider) {
            providers.push(row.provider.clone());
        }
    }
    providers.reverse();
    // 안정 정렬이라 같은 도구 안의 순서는 그대로다.
    rows.sort_by_key(|row| (row.is_current, providers.iter().position(|provider| *provider == row.provider)));
    rows
}

/// 붙여 넣은 그림을 글 칸에 놓을 글: `[image: <경로>] `. 끝의 빈칸은 이어 쓰는 글이 경로에 붙지 않게 한다.
pub fn pasted_image_text(path: &str) -> String {
    format!("[image: {path}] ")
}

/// 탐색기에서 복사한 파일 경로들을 글 칸에 놓을 글로 만든다: 경로마다 그림이면 `[image: …]`, 아니면 `[file: …]`이고 끝에 빈칸이 붙는다.
///
/// 줄바꿈 같은 제어 문자가 든 경로가 하나라도 있으면 None이다. 그 글자는 보낼 글의 줄 경계를 깨 글을 바꿀 수 있어 아무것도 넣지 않는다.
/// 경로가 없으면 빈 글자다.
///
/// Examples
/// --------
/// | 경로                      | 결과                                     |
/// |---------------------------|------------------------------------------|
/// | `C:\a\shot.PNG`           | `[image: C:\a\shot.PNG] `                |
/// | `C:\a\notes.txt`, `b.svg` | `[file: C:\a\notes.txt] [image: b.svg] ` |
/// | `/a\nb.png`                | None                                     |
pub fn pasted_paths_text(paths: &[String]) -> Option<String> {
    let has_control = paths.iter().any(|path| path.chars().any(char::is_control));
    (!has_control).then(|| {
        paths
            .iter()
            .map(|path| match kind_of(path) {
                FileKind::Image | FileKind::Svg => format!("[image: {path}] "),
                _ => format!("[file: {path}] "),
            })
            .collect()
    })
}

/// 글 속의 붙인 경로를 `runtime`이 읽는 표기로 바꾼다. WSL이면 `pasted_paths`에 있는 경로만 WSL 경로로 바뀌고(셸 감싸기는 없다 — 글은 산문이다),
/// 사용자가 글에서 지운 경로는 찾지 못해 자연히 빠진다. 그 밖의 환경이면 글 그대로다.
///
/// 앞에서부터 한 번만 훑으며 같은 자리에서 시작하는 경로가 여럿이면 가장 긴 것으로 바꾼다. 한 경로가 다른 경로의 앞부분이어도 바뀐 글을 다시 바꾸지 않는다.
///
/// Examples
/// --------
/// | 글                                     | 붙인 경로                          | 환경   | 결과                              |
/// |----------------------------------------|------------------------------------|--------|-----------------------------------|
/// | `see [image: C:\a\x.png] here`         | `C:\a\x.png`                       | Wsl    | `see [image: /mnt/c/a/x.png] here` |
/// | `[file: \\wsl.localhost\Ubuntu\home\a]` | `\\wsl.localhost\Ubuntu\home\a`    | Wsl    | `[file: /home/a]`                  |
/// | `[image: C:\a\x.png]`                  | `C:\a\x.png`                       | Native | 글 그대로                         |
/// | `[image: C:\a\x.png.png]`              | `C:\a\x.png`, `C:\a\x.png.png`   | Wsl    | `[image: /mnt/c/a/x.png.png]`      |
pub fn localized_text(
    text: &str,
    pasted_paths: &[String],
    runtime: Runtime,
) -> String {
    let mut localized = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let longest = if runtime == Runtime::Wsl {
            pasted_paths
                .iter()
                .filter(|path| !path.is_empty() && rest.starts_with(path.as_str()))
                .max_by_key(|path| path.len())
        } else {
            None
        };
        let n_taken = match longest {
            Some(path) => {
                localized.push_str(&to_wsl_path(path));
                path.len()
            }
            None => {
                let next = rest.chars().next().map_or(0, char::len_utf8);
                localized.push_str(&rest[..next]);
                next
            }
        };
        rest = &rest[n_taken..];
    }
    localized
}

/// 마지막 답의 제목. 도구를 모르면 `Last answer`다.
///
/// Examples
/// --------
/// | 도구     | 결과                    |
/// |----------|-------------------------|
/// | `Claude` | `Claude's last answer` |
/// | (모름)   | `Last answer`           |
pub fn last_answer_title(tool: Option<&str>) -> String {
    tool.map_or_else(|| "Last answer".to_string(), |tool| format!("{tool}'s last answer"))
}

/// 터미널에서 고른 글을 답으로 쓸 때의 제목. 도구를 모르면 `Selected text`다.
pub fn selected_title(tool: Option<&str>) -> String {
    tool.map_or_else(|| "Selected text".to_string(), |tool| format!("Selected text from {tool}"))
}

/// 인용 묶음에 보이는 글의 줄 수. 빈 줄은 세지 않는다.
const N_QUOTE_LINES: usize = 2;

/// 글의 앞 두 줄(빈 줄 제외). 더 있으면 마지막 줄 끝에 `…`가 붙는다.
fn preview_lines(text: &str) -> Vec<String> {
    let mut rest = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let mut lines: Vec<String> = rest.by_ref().take(N_QUOTE_LINES).map(str::to_string).collect();
    if rest.next().is_some()
        && let Some(last) = lines.last_mut()
    {
        last.push('\u{2026}');
    }
    lines
}

/// 읽어 온 기록에서 뽑은 것: 의견을 물을 답, 일 넘기기에 넘길 최근 대화, 원본 기록 파일 경로.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnsRead {
    pub opinion: Option<Opinion>,
    pub conversation: Vec<Message>,
    /// 이 컴퓨터에서 읽은 원본 대화 기록 파일 경로. 보낼 때 대상 환경에 맞춰 바꾼다.
    pub transcript_path: Option<String>,
}

/// 기록을 읽는 단계.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Turns {
    Reading,
    /// 터미널이 일하는 중이라 읽지 않았다. 일하는 중의 마지막 글은 끝난 답인지 알 수 없다.
    Skipped,
    Done(TurnsRead),
}

/// 함께 넘길 것 둘.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Share {
    Messages,
    GitDiff,
}

/// `Also shared:` 체크 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareView {
    pub share: Share,
    pub label: String,
    pub checked: bool,
}

/// 인용 묶음.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Quote {
    /// 아직 읽는 중이다.
    Reading,
    /// 보일 글이 있다. `from`은 오른쪽의 출처 글이다.
    Shown { title: String, lines: Vec<String>, from: String },
    /// 끝난 답도 고른 글도 없다.
    Empty,
}

/// 보낼 곳 행 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowView {
    pub key: String,
    pub name: String,
    pub provider: String,
    /// 이름 아래 작은 글. 없으면 빈 글이다.
    pub hint: String,
    /// 지금 쓰는 계정이다(이름 옆 `Current` 표시).
    pub is_current: bool,
    pub is_chosen: bool,
    /// 고를 수 있는 행이다. 아니면 흐리고 눌리지 않는다.
    pub can_pick: bool,
    /// 같은 대화를 다른 계정으로 이어 열 수 있는 행이다(일 넘기기에서만 뜻이 있다).
    pub is_continue: bool,
    /// 열려 있는 기존 탭을 읽기 전용 Fork로 고른 행이면 그 터미널 ID다.
    pub open_terminal_id: Option<u32>,
}

/// 시작 단추의 상태와 막힌 이유.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Readiness {
    /// 아직 보낼 수 없다. 값은 바닥에 보일 이유 글이다.
    Blocked(String),
    Ready,
}

/// 보낼 계정.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub key: String,
    pub provider: String,
    pub scope: Scope,
    pub name: String,
    /// Claude 계정이 현재 작업 폴더를 이미 신뢰했는지. 참이면 새 터미널에서도 신뢰 창 대기를 건너뛴다.
    pub is_folder_trusted: bool,
}

impl Target {
    /// 등록 계정의 번호. 기본 CLI면 None이다.
    pub fn profile_id(&self) -> Option<&str> {
        self.scope.profile.as_ref().map(|profile| profile.id.as_str())
    }
}

/// 의견을 물은 뒤 답을 돌려보낼 때 필요한 값. 표지 뒤의 대상 답을 찾는 열쇠와 원래 답을 쥔다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkSeed {
    pub marker: String,
    /// 질문을 기본 글에서 고쳐 썼으면 그 글.
    pub question: Option<String>,
    /// 의견을 물은 원래 답(대상에게 보낸 것과 같다).
    pub answer: String,
    /// 답을 받는 도구의 이름(`Antigravity`).
    pub target_tool: String,
}

/// 시작 단추가 만든 결과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    /// 대상 터미널에 의견을 묻는 글을 놓고, 답을 기다린다.
    Opinion { target: Target, text: String, link: LinkSeed },
    /// 열려 있는 기존 탭의 맥락을 원본 무영향 읽기 전용 Fork로 1회 질문한다.
    ForkOpinion { open_tab: OpenTab, text: String },
    /// 대상 터미널에 일을 넘기는 글을 놓는다.
    Handover { target: Target, text: String },
    /// 같은 대화를 대상 계정으로 이어 연다.
    Continue { target: Target },
    /// 비차단 선제 감시(Watchdog)를 시작한다. `criteria`가 None이면 감수자가 1회 자동 생성한다.
    AutoCheck {
        open_tab: Option<OpenTab>,
        target: Option<Target>,
        criteria: Option<String>,
    },
}

/// 창의 상태 전체(글은 입력칸이 쥐고 `set_text`로 알려 온다).
#[derive(Clone, Debug)]
pub struct DialogModel {
    pub origin: Origin,
    task: Task,
    // -- 글 칸 --
    /// 일마다 따로 쥔 글. 일을 바꿔도 고친 글이 남는다.
    opinion_text: String,
    handover_text: String,
    auto_check_text: String,
    /// 이미 열려 있는 다른 AI 탭 목록(원본 무영향 읽기 전용 Fork 후보).
    open_tabs: Vec<OpenTab>,
    /// 글 칸에 붙여 넣은 그림·파일의 경로(이 컴퓨터 표기). 글 칸은 이 표기로 보이고, 보낼 때 대상의 표기로 바꾼다.
    pasted_paths: Vec<String>,
    /// 파일로 저장하는 중인 붙여 넣은 그림의 수. 0보다 크면 보내지 못한다.
    n_saving_images: usize,
    /// 가장 최근 붙여넣기가 실패했거나 거부된 이유. 창 아래 줄에 경고색으로 보이고, 다음 붙여넣기를 시작하면 지운다. 보내기는 막지 않는다.
    paste_notice: Option<String>,
    // -- 읽은 것 --
    /// 읽는 중이면 None이다.
    accounts: Option<Vec<Account>>,
    turns: Turns,
    /// 읽는 중이면 None이고, 읽었는데 git 저장소가 아니면 Some(None)이다.
    git: Option<Option<GitDiff>>,
    /// 창을 열 때 터미널에서 고른 글. 끝난 답을 못 찾았을 때 답 대신 쓴다.
    selection: Option<String>,
    // -- 고른 것 --
    picks: SharePicks,
    /// 사용자가 이 창에서 직접 바꾼 체크. 늦게 온 지난 기억이 덮지 않는다.
    edited_shares: Vec<Share>,
    /// 사용자가 이 창에서 직접 고른 계정의 키.
    target_pick: Option<String>,
}

impl DialogModel {
    pub fn new(
        origin: Origin,
        selection: Option<String>,
        is_busy: bool,
    ) -> Self {
        Self {
            origin,
            task: Task::default(),
            opinion_text: Task::Opinion.default_text().to_string(),
            handover_text: Task::Handover.default_text().to_string(),
            auto_check_text: Task::AutoCheck.default_text().to_string(),
            open_tabs: Vec::new(),
            pasted_paths: Vec::new(),
            n_saving_images: 0,
            paste_notice: None,
            accounts: None,
            turns: if is_busy { Turns::Skipped } else { Turns::Reading },
            git: None,
            selection: selection.map(|text| text.trim().to_string()).filter(|text| !text.is_empty()),
            picks: SharePicks::default(),
            edited_shares: Vec::new(),
            target_pick: None,
        }
    }

    pub fn task(&self) -> Task {
        self.task
    }

    pub fn choose_task(
        &mut self,
        task: Task,
    ) {
        self.task = task;
    }

    /// 열려 있는 다른 AI 탭 목록을 갱신한다(원본 무영향 Fork 대상).
    pub fn set_open_tabs(
        &mut self,
        tabs: Vec<OpenTab>,
    ) {
        self.open_tabs = tabs;
    }

    /// 일의 글 칸에 지금 적힌 글.
    pub fn text(
        &self,
        task: Task,
    ) -> &str {
        match task {
            Task::Opinion => &self.opinion_text,
            Task::Handover => &self.handover_text,
            Task::AutoCheck => &self.auto_check_text,
        }
    }

    /// 입력칸이 알려 온 글을 그 일의 글로 쥔다.
    pub fn set_text(
        &mut self,
        task: Task,
        text: String,
    ) {
        match task {
            Task::Opinion => self.opinion_text = text,
            Task::Handover => self.handover_text = text,
            Task::AutoCheck => self.auto_check_text = text,
        }
    }

    /// 글 칸에 붙인 경로를 기억한다. 같은 경로는 한 번만 쥔다.
    pub fn add_pasted_paths(
        &mut self,
        paths: &[String],
    ) {
        for path in paths {
            if !self.pasted_paths.contains(path) {
                self.pasted_paths.push(path.clone());
            }
        }
    }

    /// 붙여넣기가 실패했거나 거부된 이유를 창 아래 줄에 알린다.
    pub fn set_paste_notice(
        &mut self,
        notice: String,
    ) {
        self.paste_notice = Some(notice);
    }

    /// 새 붙여넣기를 시작해 지난 안내를 지운다.
    pub fn clear_paste_notice(&mut self) {
        self.paste_notice = None;
    }

    /// 창 아래 줄에 보일 붙여넣기 안내. 보내기를 막는 이유가 있으면 그 이유가 먼저라 안내는 가려진다(`readiness`가 `Ready`일 때만 보인다).
    pub fn paste_notice(&self) -> Option<&str> {
        self.paste_notice.as_deref()
    }

    /// 붙여 넣은 그림을 저장하기 시작했다. 끝날 때까지 보내지 못한다.
    pub fn begin_image_save(&mut self) {
        self.n_saving_images += 1;
    }

    /// 붙여 넣은 그림의 저장이 끝났다(성공이든 실패든).
    pub fn finish_image_save(&mut self) {
        self.n_saving_images = self.n_saving_images.saturating_sub(1);
    }

    /// 계정 목록과 지난 기억을 받는다. 사용자가 이미 바꾼 체크는 지난 기억이 덮지 않는다.
    pub fn on_accounts(
        &mut self,
        accounts: Vec<Account>,
        picks: SharePicks,
    ) {
        let shown = std::mem::replace(&mut self.picks, picks);
        for share in &self.edited_shares {
            match share {
                Share::Messages => self.picks.share_messages = shown.share_messages,
                Share::GitDiff => self.picks.share_git_diff = shown.share_git_diff,
            }
        }
        self.accounts = Some(accounts);
    }

    /// 일하는 중이라 읽지 않은 기록을 지금 읽어야 하는가(터미널이 쉬는 중으로 바뀐 뒤 한 번만 참이다).
    pub fn needs_turns_read(
        &self,
        origin_is_busy: bool,
    ) -> bool {
        self.turns == Turns::Skipped && !origin_is_busy
    }

    /// 기록 읽기를 시작했다고 표시한다. 이때부터 읽은 기록을 받는다.
    pub fn begin_turns_read(&mut self) {
        if self.turns == Turns::Skipped {
            self.turns = Turns::Reading;
        }
    }

    /// 읽은 기록을 받는다. 터미널이 일하는 중이라 읽지 않았으면 받지 않는다.
    pub fn on_turns(
        &mut self,
        read: TurnsRead,
    ) {
        if self.turns == Turns::Reading {
            self.turns = Turns::Done(read);
        }
    }

    /// 읽은 git 변경을 받는다. git 저장소가 아니면 None이다.
    pub fn on_git(
        &mut self,
        diff: Option<GitDiff>,
    ) {
        self.git = Some(diff);
    }

    pub fn is_reading_accounts(&self) -> bool {
        self.accounts.is_none()
    }

    pub fn is_reading_git(&self) -> bool {
        self.git.is_none()
    }

    pub fn accounts(&self) -> &[Account] {
        self.accounts.as_deref().unwrap_or_default()
    }

    /// 원래 터미널에서 도는 도구의 이름(`Claude`). 도구를 모르면 None이다.
    pub fn origin_tool(&self) -> Option<String> {
        self.origin.provider.as_deref().and_then(Providers::find).map(|provider| provider.title.to_string())
    }

    /// 의견을 물을 답: 끝난 답을 찾았으면 그 답, 못 찾았으면 터미널에서 고른 글. 둘 다 없으면 None이다.
    fn answer(&self) -> Option<String> {
        let found = match &self.turns {
            Turns::Done(read) => read.opinion.as_ref().map(|opinion| opinion.answer.clone()),
            _ => None,
        };
        found.filter(|answer| !answer.trim().is_empty()).or_else(|| self.selection.clone())
    }

    /// 끝난 답을 기록에서 찾았는가(찾았으면 그 앞 대화와 마지막 사람 글도 있다).
    fn found(&self) -> Option<&Opinion> {
        match &self.turns {
            Turns::Done(read) => read.opinion.as_ref().filter(|opinion| !opinion.answer.trim().is_empty()),
            _ => None,
        }
    }

    /// 인용 묶음.
    pub fn quote(&self) -> Quote {
        let tool = self.origin_tool();
        let from = self.origin.account_name.clone();
        match (self.found(), &self.selection, &self.turns) {
            (Some(opinion), _, _) => {
                Quote::Shown { title: last_answer_title(tool.as_deref()), lines: preview_lines(&opinion.answer), from }
            }
            (None, _, Turns::Reading) => Quote::Reading,
            (None, Some(selection), _) => {
                Quote::Shown { title: selected_title(tool.as_deref()), lines: preview_lines(selection), from }
            }
            (None, None, _) => Quote::Empty,
        }
    }

    /// 일 넘기기가 함께 넘길 대화: 기록의 최근 대화, 없으면 고른 글 하나.
    fn conversation(&self) -> Vec<Message> {
        let read = match &self.turns {
            Turns::Done(read) if !read.conversation.is_empty() => Some(read.conversation.clone()),
            _ => None,
        };
        read.unwrap_or_else(|| {
            self.selection.iter().map(|text| Message { speaker: Speaker::Assistant, text: text.clone() }).collect()
        })
    }

    /// 체크로 함께 넘길 수 있는 앞 대화의 건수. 기록에서 읽은 것만 센다(고른 글 한 건은 늘 간다).
    fn n_shareable_messages(&self) -> usize {
        match (&self.turns, self.task) {
            (Turns::Done(read), Task::Opinion) => read
                .opinion
                .as_ref()
                .filter(|opinion| !opinion.answer.trim().is_empty())
                .map_or(0, |opinion| opinion.earlier.len()),
            (Turns::Done(read), Task::Handover) => read.conversation.len(),
            _ => 0,
        }
    }

    /// 넘길 수 있는 것의 체크 항목. 읽지 못한 것(기록 없음, git 저장소가 아님)은 항목이 없다.
    pub fn shares(&self) -> Vec<ShareView> {
        let mut views = Vec::new();
        let n_messages = self.n_shareable_messages();
        if n_messages > 0 {
            let noun = if n_messages == 1 { "message" } else { "messages" };
            views.push(ShareView {
                share: Share::Messages,
                label: format!("Last {n_messages} {noun}"),
                checked: self.picks.share_messages,
            });
        }
        if let Some(diff) = self.git.as_ref().and_then(Option::as_ref).filter(|diff| diff.n_files > 0) {
            let noun = if diff.n_files == 1 { "file" } else { "files" };
            views.push(ShareView {
                share: Share::GitDiff,
                label: format!("git diff ({} {noun})", diff.n_files),
                checked: self.picks.share_git_diff,
            });
        }
        views
    }

    pub fn toggle_share(
        &mut self,
        share: Share,
    ) {
        let flag = match share {
            Share::Messages => &mut self.picks.share_messages,
            Share::GitDiff => &mut self.picks.share_git_diff,
        };
        *flag = !*flag;
        if !self.edited_shares.contains(&share) {
            self.edited_shares.push(share);
        }
    }

    /// 지금 쓰는 계정의 키. 계정 목록의 첫 행이 터미널의 계정일 때만 있다.
    fn current_key(&self) -> Option<String> {
        let first = self.accounts().first()?;
        let origin_scope = self.origin.scope.as_ref().filter(|scope| !scope.custom)?;
        (first.listed.scope.provider == origin_scope.provider).then(|| first.key())
    }

    /// 같은 대화를 이어 열 수 있는 계정인가.
    fn way_of(
        &self,
        account: &Account,
    ) -> HandoverWay {
        match (&self.origin.source, account.profile()) {
            (Some(source), Some(profile)) => handover_way(source, profile, true),
            _ => HandoverWay::Text,
        }
    }

    /// 보낼 곳 행. `resting`은 그 계정의 쉬는 터미널 이름을 돌려준다(없으면 None).
    ///
    /// 의견은 다른 도구의 계정이 앞에 오고(도구 순서는 뒤집고 도구 안에서는 등록 순서) 지금 계정이 맨 뒤다. 일 넘기기는 지금 계정이 맨 앞이다.
    /// 고를 수 없는 기본 CLI는 고를 수 있는 행이 있을 때 뺀다.
    pub fn rows(
        &self,
        resting: &dyn Fn(&Account) -> Option<String>,
    ) -> Vec<RowView> {
        let current = self.current_key();
        let rows = self
            .accounts()
            .iter()
            .map(|account| {
                let key = account.key();
                let tool = Providers::find(&account.listed.scope.provider).map_or("", |provider| provider.title);
                let is_current = current.as_deref() == Some(key.as_str());
                let way = self.way_of(account);
                let open_terminal = resting(account);
                // 기본 CLI가 등록 계정과 같은 로그인이면 그 등록 계정이 `Current`로 보여도 이어 열 수 있다(계정 메뉴와 같다).
                let is_continue = self.task == Task::Handover && way == HandoverWay::Continue;
                // 이어 열기는 터미널을 새로 찾지 않는다. 글로 넘기는 길은 쉬는 터미널이 있거나 새 터미널을 열 수 있어야 한다.
                let (can_pick, hint) = if is_continue {
                    (true, format!("Another {tool} account. Keeps the whole conversation"))
                } else if self.task == Task::Handover && is_current {
                    (false, String::new())
                } else if let Some(name) = open_terminal {
                    (
                        true,
                        if self.task == Task::Opinion {
                            format!("Uses the open terminal {name}")
                        } else {
                            handover_hint()
                        },
                    )
                } else if account.profile().is_none() {
                    (false, format!("Open {} terminal in this folder first", with_article(tool)))
                } else if let Err(reason) = &account.open {
                    (false, reason.clone())
                } else {
                    (
                        true,
                        if self.task == Task::Opinion { "Opens a new terminal".to_string() } else { handover_hint() },
                    )
                };
                let row = RowView {
                    key,
                    name: account.name.clone(),
                    provider: account.listed.scope.provider.clone(),
                    hint,
                    is_current,
                    is_chosen: false,
                    can_pick,
                    is_continue,
                    open_terminal_id: None,
                };
                (row, account.profile().is_none())
            })
            .collect::<Vec<_>>();
        let mut rows = without_unusable_defaults(rows);
        if matches!(self.task, Task::Opinion | Task::AutoCheck) {
            rows = opinion_order(rows);
            // 열려 있는 다른 AI 탭들을 목록 앞에 올려 원본 무영향 읽기 전용 Fork로 바로 고를 수 있게 한다.
            let mut open_rows: Vec<RowView> = self
                .open_tabs
                .iter()
                .map(|tab| {
                    let status = if tab.is_resting { "Idle" } else { "Working" };
                    let label = if tab.account_label.is_empty() {
                        tab.name.clone()
                    } else {
                        format!("{} \u{b7} {}", tab.name, tab.account_label)
                    };
                    RowView {
                        key: tab.key(),
                        name: label,
                        provider: tab.provider.clone(),
                        hint: format!("{status} \u{b7} Silent copy of this chat (tab untouched)"),
                        is_current: false,
                        is_chosen: false,
                        can_pick: true,
                        is_continue: false,
                        open_terminal_id: Some(tab.terminal_id),
                    }
                })
                .collect();
            open_rows.extend(rows);
            rows = open_rows;
        }
        let chosen = self.chosen_key(&rows);
        for row in &mut rows {
            row.is_chosen = chosen.as_deref() == Some(row.key.as_str());
        }
        rows
    }

    /// 고른 계정의 키: 이 창에서 직접 고른 행이 아직 고를 수 있으면 그것, 아니면 기본 대상.
    fn chosen_key(
        &self,
        rows: &[RowView],
    ) -> Option<String> {
        let pickable = |key: &str| rows.iter().any(|row| row.can_pick && row.key == key);
        let provider = self.origin.provider.as_deref().unwrap_or("");
        let remembered = self.picks.target(provider).filter(|key| pickable(key)).map(str::to_string);
        self.target_pick
            .clone()
            .filter(|key| pickable(key))
            .or(remembered)
            .or_else(|| rows.iter().find(|row| row.can_pick && row.provider != provider).map(|row| row.key.clone()))
            .or_else(|| rows.iter().find(|row| row.can_pick && !row.is_current).map(|row| row.key.clone()))
    }

    /// 행을 눌러 보낼 곳을 고른다. 고를 수 없는 행이면 아무 일도 없다.
    pub fn choose_target(
        &mut self,
        key: &str,
        rows: &[RowView],
    ) {
        if rows.iter().any(|row| row.key == key && row.can_pick) {
            self.target_pick = Some(key.to_string());
        }
    }

    fn chosen<'a>(
        &self,
        rows: &'a [RowView],
    ) -> Option<&'a RowView> {
        rows.iter().find(|row| row.is_chosen)
    }

    /// 같은 대화를 이어 여는 보내기인가(글 칸과 `Also shared`가 필요 없다).
    pub fn is_continue(
        &self,
        rows: &[RowView],
    ) -> bool {
        self.chosen(rows).is_some_and(|row| row.is_continue)
    }

    /// 보낼 곳 이름. 그 도구의 계정이 하나뿐이면 도구 이름만이다.
    fn short_name(
        &self,
        row: &RowView,
    ) -> String {
        let n_same_tool =
            self.accounts().iter().filter(|account| account.listed.scope.provider == row.provider).count();
        let tool = Providers::find(&row.provider).map(|provider| provider.title.to_string());
        match tool {
            Some(tool) if n_same_tool == 1 => tool,
            _ => row.name.clone(),
        }
    }

    /// 시작 단추의 글: `Send to <이름>`, `Continue with <이름>`, `Start Auto-check with <이름>`.
    pub fn start_label(
        &self,
        rows: &[RowView],
    ) -> String {
        match self.chosen(rows) {
            Some(row) if self.task == Task::AutoCheck => format!("Start Auto-check with {}", self.short_name(row)),
            Some(row) if row.is_continue => format!("Continue with {}", self.short_name(row)),
            Some(row) if row.open_terminal_id.is_some() => format!("Ask {} (silent copy)", row.name),
            Some(row) => format!("Send to {}", self.short_name(row)),
            None if self.task == Task::AutoCheck => "Start Auto-check".to_string(),
            None => "Send".to_string(),
        }
    }

    /// 지금 보낼 수 있는지. 기다려도 풀리지 않는 이유는 읽는 중보다 뒤에 알린다.
    ///
    /// Examples
    /// --------
    /// | 상황                                         | 결과                       |
    /// |----------------------------------------------|----------------------------|
    /// | 붙여 넣은 그림을 저장하는 중                 | `Saving the image…`          |
    /// | 계정을 읽는 중                               | `Reading accounts…`          |
    /// | 기록을 읽는 중(이어 열기가 아님)             | `Reading the last answer…`   |
    /// | 폴더를 읽는 중(이어 열기가 아님)             | `Reading the folder…`        |
    /// | 원래 터미널이 일하는 중(이어 열기가 아님)    | `Claude is still working…`   |
    /// | 의견인데 답도 고른 글도 없음                 | `No finished answer found…`  |
    /// | 글 칸이 비어 있음(이어 열기가 아님)          | `Write a question`           |
    /// | 고른 곳이 없음                               | `Choose where to send`       |
    pub fn readiness(
        &self,
        rows: &[RowView],
        origin_is_busy: bool,
    ) -> Readiness {
        let is_continue = self.is_continue(rows);
        let is_auto_check = self.task == Task::AutoCheck;
        let tool = self.origin_tool().unwrap_or_else(|| "The AI".to_string());
        // 일하는 중이라 건너뛴 기록은 쉬는 중이 된 뒤 읽기 전까지 읽는 중과 같다.
        let is_reading_turns = self.turns == Turns::Reading || (self.turns == Turns::Skipped && !origin_is_busy);
        let reason = if self.n_saving_images > 0 {
            Some(label::SAVING_IMAGE.to_string())
        } else if self.accounts.is_none() {
            Some(label::READING_ACCOUNTS.to_string())
        } else if is_auto_check {
            // 비차단 감시는 작업자가 일하는 중이거나 글 칸이 비어 있어도 바로 시작할 수 있다.
            if self.chosen(rows).is_none() { Some(label::NO_TARGET.to_string()) } else { None }
        } else if !is_continue && self.origin.folder.is_empty() {
            Some(label::NO_FOLDER.to_string())
        } else if !is_continue && is_reading_turns {
            Some(label::READING_ANSWER.to_string())
        } else if !is_continue && self.git.is_none() {
            Some(label::READING_FOLDER.to_string())
        } else if !is_continue && origin_is_busy {
            Some(format!("{tool} is still working. Wait for it to finish."))
        } else if !is_continue && self.task == Task::Opinion && self.answer().is_none() {
            Some(label::NO_ANSWER.to_string())
        } else if !is_continue && self.text(self.task).trim().is_empty() {
            Some(self.task.blank_reason().to_string())
        } else if self.chosen(rows).is_none() {
            Some(label::NO_TARGET.to_string())
        } else {
            None
        };
        reason.map_or(Readiness::Ready, Readiness::Blocked)
    }

    /// 다음에 되살릴 기억: 체크 둘과 원래 도구별 지난 대상.
    pub fn picks_to_save(
        &self,
        rows: &[RowView],
    ) -> SharePicks {
        let mut picks = self.picks.clone();
        // 같은 대화를 이어 연 계정이나 일회성 열린 탭 ID(`open:<id>`)는 다음 세션 기억에 저장하지 않는다.
        if let (Some(provider), Some(row)) = (self.origin.provider.as_deref(), self.chosen(rows))
            && !row.is_continue
            && row.open_terminal_id.is_none()
        {
            picks.remember_target(provider, &row.key);
        }
        picks
    }

    /// 시작 단추가 만드는 결과. 보낼 수 없는 상태면 None이다. `marker`는 의견을 묻는 글 끝에 붙는 표지다.
    pub fn start(
        &self,
        rows: &[RowView],
        origin_is_busy: bool,
        marker: &str,
    ) -> Option<Start> {
        let row = self.chosen(rows).filter(|_| self.readiness(rows, origin_is_busy) == Readiness::Ready)?;
        let text = self.text(self.task).trim().to_string();
        if self.task == Task::AutoCheck {
            let criteria = (!text.is_empty()).then_some(text);
            if let Some(tab_id) = row.open_terminal_id {
                let open_tab = self.open_tabs.iter().find(|t| t.terminal_id == tab_id)?.clone();
                return Some(Start::AutoCheck { open_tab: Some(open_tab), target: None, criteria });
            }
            let account = self.accounts().iter().find(|account| account.key() == row.key)?;
            let target = Target {
                key: row.key.clone(),
                provider: row.provider.clone(),
                scope: account.listed.scope.clone(),
                name: account.name.clone(),
                is_folder_trusted: account.is_folder_trusted,
            };
            return Some(Start::AutoCheck { open_tab: None, target: Some(target), criteria });
        }
        if let Some(tab_id) = row.open_terminal_id
            && self.task == Task::Opinion
        {
            let open_tab = self.open_tabs.iter().find(|t| t.terminal_id == tab_id)?.clone();
            let answer = self.answer()?;
            let origin_tool = self.origin_tool().unwrap_or_default();
            let git_diff = self
                .git
                .as_ref()
                .and_then(Option::as_ref)
                .filter(|diff| self.picks.share_git_diff && diff.n_files > 0)
                .map(|diff| diff.text.clone())
                .unwrap_or_default();
            let (earlier, user_message) = match self.found() {
                Some(opinion) => (
                    if self.picks.share_messages { opinion.earlier.clone() } else { Vec::new() },
                    opinion.question.clone(),
                ),
                None => (Vec::new(), String::new()),
            };
            let prompt = opinion_prompt(&origin_tool, &text, &earlier, &user_message, &answer, &git_diff, marker);
            return Some(Start::ForkOpinion { open_tab, text: prompt });
        }
        let account = self.accounts().iter().find(|account| account.key() == row.key)?;
        let target = Target {
            key: row.key.clone(),
            provider: row.provider.clone(),
            scope: account.listed.scope.clone(),
            name: account.name.clone(),
            is_folder_trusted: account.is_folder_trusted,
        };
        let origin_tool = self.origin_tool().unwrap_or_default();
        let git_diff = self
            .git
            .as_ref()
            .and_then(Option::as_ref)
            .filter(|diff| self.picks.share_git_diff && diff.n_files > 0)
            .map(|diff| diff.text.clone())
            .unwrap_or_default();
        // 글 칸에는 이 컴퓨터 표기의 경로가 보인다. 보낼 글은 받는 쪽이 읽는 표기로 바꾸고,
        // 답을 돌려받을 때 원래 터미널에 되짚어 보여 줄 질문은 원래 터미널의 표기로 바꾼다.
        let sent_text = localized_text(&text, &self.pasted_paths, account.listed.runtime);
        let started = if row.is_continue {
            Start::Continue { target }
        } else if self.task == Task::Handover {
            let messages = self.handover_messages();
            let transcript_path = self.handover_transcript_path(account.listed.runtime);
            Start::Handover {
                target,
                text: handover_prompt(&origin_tool, &sent_text, &messages, &git_diff, transcript_path.as_deref()),
            }
        } else {
            let answer = self.answer()?;
            let (earlier, user_message) = match self.found() {
                Some(opinion) => (
                    if self.picks.share_messages { opinion.earlier.clone() } else { Vec::new() },
                    opinion.question.clone(),
                ),
                None => (Vec::new(), String::new()),
            };
            let prompt = opinion_prompt(&origin_tool, &sent_text, &earlier, &user_message, &answer, &git_diff, marker);
            let origin_text = localized_text(&text, &self.pasted_paths, self.origin.runtime);
            let link = LinkSeed {
                marker: marker.to_string(),
                question: CheckKind::of_question(&origin_text).question().map(str::to_string),
                answer,
                target_tool: Providers::find(&row.provider)
                    .map(|provider| provider.title.to_string())
                    .unwrap_or_default(),
            };
            Start::Opinion { target, text: prompt, link }
        };
        Some(started)
    }

    /// 일 넘기기에 실제로 넘길 대화: 체크를 껐으면 비어 있다(고른 글 한 건은 체크와 무관하게 간다).
    fn handover_messages(&self) -> Vec<Message> {
        let from_record = matches!(&self.turns, Turns::Done(read) if !read.conversation.is_empty());
        if from_record && !self.picks.share_messages { Vec::new() } else { self.conversation() }
    }

    /// 일 넘기기에 참고용으로 붙일 원본 대화 파일 경로. 대화 공유 체크가 켜져 있고 경로를 알 때만 대상 환경 표기로 넘긴다.
    fn handover_transcript_path(
        &self,
        target_runtime: Runtime,
    ) -> Option<String> {
        if !self.picks.share_messages {
            return None;
        }
        let path = match &self.turns {
            Turns::Done(read) => read.transcript_path.as_deref()?,
            _ => return None,
        };
        Some(if target_runtime == Runtime::Wsl { to_wsl_path(path) } else { path.to_string() })
    }
}

fn handover_hint() -> String {
    "Gets the last messages and code changes".to_string()
}

#[cfg(test)]
mod tests {
    use paddock_core::agent_account::Linked;
    use paddock_core::another_ai::transcript::{Message, Speaker};

    use super::*;

    fn profile(
        id: &str,
        provider: &str,
        label: &str,
        distribution: Option<&str>,
    ) -> AccountProfile {
        AccountProfile {
            id: id.to_string(),
            provider: provider.to_string(),
            label: label.to_string(),
            runtime: if distribution.is_some() { Runtime::Wsl } else { Runtime::Native },
            wsl_distribution: distribution.map(str::to_string),
        }
    }

    fn origin(scope: Option<Scope>) -> Origin {
        Origin {
            name: "api".to_string(),
            account_name: "Claude \u{b7} Main".to_string(),
            folder: "/repo".to_string(),
            runtime: Runtime::Native,
            distribution: None,
            provider: scope.as_ref().map(|scope| scope.provider.clone()),
            scope,
            source: None,
        }
    }

    fn listed(scope: Scope) -> Listed {
        Listed { scope, runtime: Runtime::Native, distribution: None }
    }

    fn registered(
        id: &str,
        provider: &str,
        label: &str,
    ) -> Account {
        let scope = Scope::of_profile(&profile(id, provider, label, None));
        let listed = listed(scope);
        Account {
            name: account_names(std::slice::from_ref(&listed)).remove(0),
            listed,
            open: Ok(()),
            is_folder_trusted: false,
        }
    }

    fn default_cli(provider: &str) -> Account {
        let listed = listed(Scope::provider(provider));
        Account {
            name: account_names(std::slice::from_ref(&listed)).remove(0),
            listed,
            open: Err("Not opened".to_string()),
            is_folder_trusted: false,
        }
    }

    /// 지금 계정(Claude · Main)이 맨 앞이고, 같은 도구의 다른 계정, 다른 도구가 뒤따르는 목록.
    fn three_accounts() -> Vec<Account> {
        vec![registered("c1", "claude", "Main"), registered("c2", "claude", "Work"), registered("a1", "agy", "Main")]
    }

    fn message(
        speaker: Speaker,
        text: &str,
    ) -> Message {
        Message { speaker, text: text.to_string() }
    }

    fn turns_read() -> TurnsRead {
        TurnsRead {
            opinion: Some(Opinion {
                question: "why".to_string(),
                answer: "ANSWER-TEXT".to_string(),
                earlier: vec![message(Speaker::User, "before"), message(Speaker::Assistant, "reply")],
            }),
            conversation: vec![
                message(Speaker::User, "before"),
                message(Speaker::Assistant, "reply"),
                message(Speaker::User, "why"),
                message(Speaker::Assistant, "ANSWER-TEXT"),
            ],
            transcript_path: None,
        }
    }

    fn diff() -> GitDiff {
        GitDiff { text: "DIFF-TEXT".to_string(), n_files: 2 }
    }

    fn model_with(
        accounts: Vec<Account>,
        picks: SharePicks,
    ) -> DialogModel {
        let main = Scope::of_profile(&profile("c1", "claude", "Main", None));
        let mut model = DialogModel::new(origin(Some(main)), None, false);
        model.on_accounts(accounts, picks);
        model.on_turns(turns_read());
        model.on_git(Some(diff()));
        model
    }

    fn ready_model() -> DialogModel {
        model_with(three_accounts(), SharePicks::default())
    }

    fn no_resting(_account: &Account) -> Option<String> {
        None
    }

    fn chosen(rows: &[RowView]) -> Option<&str> {
        rows.iter().find(|row| row.is_chosen).map(|row| row.key.as_str())
    }

    fn git_flag(model: &DialogModel) -> Option<bool> {
        model.shares().iter().find(|view| view.share == Share::GitDiff).map(|view| view.checked)
    }

    fn blocked(text: &str) -> Readiness {
        Readiness::Blocked(text.to_string())
    }

    #[test]
    fn test_list_puts_the_terminal_account_first_then_its_tool() {
        let profiles = [
            profile("c1", "claude", "Main", Some("Ubuntu")),
            profile("x1", "codex", "Main", Some("Ubuntu")),
            profile("x2", "codex", "Extra", None),
        ];
        let wsl_origin = Origin {
            runtime: Runtime::Wsl,
            distribution: Some("Ubuntu".to_string()),
            ..origin(Some(Scope::of_profile(&profiles[2])))
        };
        let listed = list_accounts(&profiles, &wsl_origin, &|id| id == "agy");
        let keys: Vec<String> = listed.iter().map(|item| scope_key(&item.scope)).collect();
        assert_eq!(keys, ["codex:x2", "codex:x1", "claude:c1", "agy:default"]);
        assert_eq!(listed[3].distribution.as_deref(), Some("Ubuntu"));
    }

    #[test]
    fn test_default_cli_signed_in_as_a_registered_account_is_one_row() {
        let default_scope = Scope {
            linked: Some(Linked { id: "c1".to_string(), label: "Main".to_string() }),
            ..Scope::provider("claude")
        };
        let wsl_origin = Origin {
            runtime: Runtime::Wsl,
            distribution: Some("Ubuntu".to_string()),
            ..origin(Some(default_scope.clone()))
        };
        let keys = |profiles: &[AccountProfile]| -> Vec<String> {
            list_accounts(profiles, &wsl_origin, &|_| false).iter().map(|item| scope_key(&item.scope)).collect()
        };
        assert_eq!(keys(&[profile("c1", "claude", "Main", Some("ubuntu"))]), ["claude:c1"]);
        // 다른 환경의 계정이면 로그인이 같아도 두 행을 둔다.
        assert_eq!(keys(&[profile("c1", "claude", "Main", None)]), ["claude:default", "claude:c1"]);
    }

    #[test]
    fn test_an_unregistered_folder_is_not_listed() {
        let listed = list_accounts(&[], &origin(Some(Scope::custom("claude"))), &|_| false);
        assert_eq!(listed, []);
    }

    #[test]
    fn test_names_never_repeat() {
        let items: Vec<Listed> = [Some("Ubuntu"), None, None]
            .iter()
            .map(|distribution| Listed {
                scope: Scope::of_profile(&profile("i", "claude", "Main", *distribution)),
                runtime: if distribution.is_some() { Runtime::Wsl } else { Runtime::Native },
                distribution: distribution.map(str::to_string),
            })
            .collect();
        assert_eq!(
            account_names(&items),
            [
                "Claude \u{b7} Main \u{b7} WSL \u{b7} Ubuntu",
                "Claude \u{b7} Main \u{b7} This device",
                "Claude \u{b7} Main \u{b7} This device 2"
            ]
        );
        assert_eq!(account_names(&items[..1]), ["Claude \u{b7} Main"]);
    }

    /// T19: 기본으로 잡힌 계정이 없어도 보낼 곳 행이 비지 않고 막힌 이유가 보인다.
    #[test]
    fn test_target_rows_stay_when_no_account_can_be_chosen() {
        let mut model = DialogModel::new(origin(Some(Scope::provider("claude"))), None, false);
        model.on_accounts(vec![default_cli("claude"), default_cli("agy")], SharePicks::default());
        model.on_turns(turns_read());
        model.on_git(None);
        let rows = model.rows(&no_resting);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| !row.can_pick && !row.is_chosen));
        assert_eq!(model.readiness(&rows, false), blocked(label::NO_TARGET));
        assert_eq!(model.start_label(&rows), "Send");
    }

    /// T20: 끈 git diff가 계정을 읽은 뒤에도 꺼진 채다(지난 기억이 늦게 와도).
    #[test]
    fn test_a_late_read_keeps_the_git_diff_the_user_turned_off() {
        let saved_off = SharePicks { share_git_diff: false, ..SharePicks::default() };
        let mut remembered = DialogModel::new(origin(None), None, false);
        remembered.on_git(Some(diff()));
        remembered.on_accounts(three_accounts(), saved_off);
        assert_eq!(git_flag(&remembered), Some(false), "a saved off stays off");
        let mut turned_off = DialogModel::new(origin(None), None, false);
        turned_off.on_git(Some(diff()));
        assert_eq!(git_flag(&turned_off), Some(true), "the first open has it on");
        turned_off.toggle_share(Share::GitDiff);
        turned_off.on_accounts(three_accounts(), SharePicks::default());
        assert_eq!(git_flag(&turned_off), Some(false), "the saved on does not come back");
        // 켠 것도 늦게 온 지난 기억(끔)이 되돌리지 않는다.
        let mut turned_on = DialogModel::new(origin(None), None, false);
        turned_on.on_git(Some(diff()));
        turned_on.on_accounts(three_accounts(), SharePicks { share_git_diff: false, ..SharePicks::default() });
        turned_on.toggle_share(Share::GitDiff);
        turned_on.on_accounts(three_accounts(), SharePicks { share_git_diff: false, ..SharePicks::default() });
        assert_eq!(git_flag(&turned_on), Some(true));
    }

    /// T21: 답 미리보기는 빈 줄을 건너뛴 두 줄이고, 더 있으면 마지막 줄 끝에 말줄임표가 붙는다.
    #[test]
    fn test_the_answer_preview_skips_blank_lines() {
        assert_eq!(preview_lines("first\n\n  \nsecond\n\nthird"), ["first", "second\u{2026}"]);
        assert_eq!(preview_lines("only"), ["only"]);
        assert_eq!(preview_lines("a\n\nb\n"), ["a", "b"]);
        let multi = TurnsRead {
            opinion: Some(Opinion {
                question: "q".to_string(),
                answer: "x\n\n\ny\nz".to_string(),
                earlier: Vec::new(),
            }),
            ..TurnsRead::default()
        };
        let mut again = DialogModel::new(origin(None), None, false);
        again.on_turns(multi);
        assert_eq!(
            again.quote(),
            Quote::Shown {
                title: "Last answer".to_string(),
                lines: vec!["x".to_string(), "y\u{2026}".to_string()],
                from: "Claude \u{b7} Main".to_string()
            }
        );
    }

    /// T22: 일 넘기기에서는 지금 계정을 고를 수 없고, 의견에서는 고를 수 있다.
    #[test]
    fn test_the_current_account_can_only_be_asked_not_handed_over() {
        let mut model = ready_model();
        let opinion = model.rows(&no_resting);
        let current = opinion.iter().find(|row| row.key == "claude:c1").unwrap();
        assert!(current.is_current && current.can_pick, "{current:?}");
        assert_eq!(opinion.last().map(|row| row.key.as_str()), Some("claude:c1"), "the current account comes last");
        model.choose_task(Task::Handover);
        let handover = model.rows(&no_resting);
        assert_eq!(handover.first().map(|row| row.key.as_str()), Some("claude:c1"), "the current account comes first");
        assert!(!handover[0].can_pick && handover[0].is_current && !handover[0].is_chosen);
        // 직접 지금 계정을 골랐어도 일 넘기기로 바꾸면 고를 수 있는 기본 대상으로 돌아간다.
        let mut picked = ready_model();
        let rows = picked.rows(&no_resting);
        picked.choose_target("claude:c1", &rows);
        assert_eq!(chosen(&picked.rows(&no_resting)), Some("claude:c1"));
        picked.choose_task(Task::Handover);
        assert_eq!(chosen(&picked.rows(&no_resting)), Some("agy:a1"));
    }

    /// T23: 원래 터미널이 일하는 중이면 의견과 글로 넘기기는 막히고, 같은 대화를 이어 여는 것은 막히지 않는다.
    #[test]
    fn test_a_busy_terminal_blocks_everything_but_continuing_the_conversation() {
        let main = profile("c1", "claude", "Main", None);
        let source = SwitchSource {
            provider: "claude".to_string(),
            runtime: Runtime::Native,
            wsl_distribution: None,
            account_id: Some("c1".to_string()),
        };
        let mut model =
            DialogModel::new(Origin { source: Some(source), ..origin(Some(Scope::of_profile(&main))) }, None, false);
        model.on_accounts(three_accounts(), SharePicks::default());
        model.on_turns(turns_read());
        model.on_git(Some(diff()));
        let rows = model.rows(&no_resting);
        let busy = blocked("Claude is still working. Wait for it to finish.");
        assert_eq!(model.readiness(&rows, false), Readiness::Ready);
        assert_eq!(model.readiness(&rows, true), busy);
        model.choose_task(Task::Handover);
        let rows = model.rows(&no_resting);
        assert_eq!(chosen(&rows), Some("agy:a1"));
        assert_eq!(model.readiness(&rows, true), busy, "a text handover waits too");
        let mut model_continue = model.clone();
        model_continue.choose_target("claude:c2", &rows);
        let rows = model_continue.rows(&no_resting);
        assert!(model_continue.is_continue(&rows));
        assert_eq!(model_continue.readiness(&rows, true), Readiness::Ready);
        assert_eq!(model_continue.start_label(&rows), "Continue with Claude \u{b7} Work");
    }

    /// T24: 끝난 답이 없으면 고른 글이 답이 된다. 둘 다 없으면 의견은 막히고 일 넘기기는 보낼 수 있다.
    #[test]
    fn test_a_selection_stands_in_for_the_answer_and_nothing_blocks_only_the_opinion() {
        let main = Scope::of_profile(&profile("c1", "claude", "Main", None));
        let build = |selection: Option<&str>| {
            let mut model = DialogModel::new(origin(Some(main.clone())), selection.map(str::to_string), false);
            model.on_accounts(three_accounts(), SharePicks::default());
            model.on_turns(TurnsRead::default());
            model.on_git(Some(diff()));
            model
        };
        let model = build(Some("  picked words\nsecond  "));
        let rows = model.rows(&no_resting);
        assert_eq!(model.readiness(&rows, false), Readiness::Ready);
        assert_eq!(
            model.quote(),
            Quote::Shown {
                title: "Selected text from Claude".to_string(),
                lines: vec!["picked words".to_string(), "second".to_string()],
                from: "Claude \u{b7} Main".to_string()
            }
        );
        let Some(Start::Opinion { text, link, .. }) = model.start(&rows, false, "paddock-0000abcd") else {
            panic!("expected an opinion start");
        };
        assert!(text.contains("picked words"), "{text}");
        assert!(!text.contains("<user_message>") && text.contains("Answer in the language of the question."), "{text}");
        assert_eq!(link.answer, "picked words\nsecond");
        let none = build(None);
        let rows = none.rows(&no_resting);
        assert_eq!(none.readiness(&rows, false), blocked(label::NO_ANSWER));
        assert_eq!(none.quote(), Quote::Empty);
        let mut handover = build(None);
        handover.choose_task(Task::Handover);
        let rows = handover.rows(&no_resting);
        assert_eq!(handover.readiness(&rows, false), Readiness::Ready);
        let Some(Start::Handover { text, .. }) = handover.start(&rows, false, "paddock-0000abcd") else {
            panic!("expected a handover start");
        };
        assert!(text.contains("<git_diff>") && !text.contains("<conversation>"), "{text}");
    }

    /// T25: 일을 바꿔도 각 일의 글 칸에 고친 글이 남는다.
    #[test]
    fn test_each_task_keeps_its_own_edited_text() {
        let mut model = ready_model();
        assert_eq!(model.text(Task::Opinion), CheckKind::DEFAULT_QUESTION);
        assert_eq!(model.text(Task::Handover), "Continue this work from here.");
        model.set_text(Task::Opinion, "Is there a simpler way?".to_string());
        model.choose_task(Task::Handover);
        model.set_text(Task::Handover, "  ".to_string());
        let rows = model.rows(&no_resting);
        assert_eq!(model.readiness(&rows, false), blocked(label::NO_NEXT_STEP));
        model.set_text(Task::Handover, "Fix the tests".to_string());
        model.choose_task(Task::Opinion);
        assert_eq!(model.text(Task::Opinion), "Is there a simpler way?");
        assert_eq!(model.text(Task::Handover), "Fix the tests");
        model.set_text(Task::Opinion, String::new());
        let rows = model.rows(&no_resting);
        assert_eq!(model.readiness(&rows, false), blocked(label::NO_QUESTION));
    }

    /// T26: 시작 결과. 의견은 글과 돌려받을 열쇠를, 글로 넘기기는 글만, 이어 열기는 계정만 낸다.
    #[test]
    fn test_start_results_follow_the_task_and_the_target() {
        let mut model = ready_model();
        let rows = model.rows(&no_resting);
        let Some(Start::Opinion { target, text, link }) = model.start(&rows, false, "paddock-1234abcd") else {
            panic!("expected an opinion start");
        };
        assert_eq!((target.key.as_str(), target.profile_id(), target.provider.as_str()), ("agy:a1", Some("a1"), "agy"));
        assert!(text.contains("Do not change any files") && text.contains("(Paddock ref paddock-1234abcd."), "{text}");
        assert!(
            text.contains("<earlier_messages>") && text.contains("<git_diff>") && text.contains("DIFF-TEXT"),
            "{text}"
        );
        assert_eq!(
            link,
            LinkSeed {
                marker: "paddock-1234abcd".to_string(),
                question: None,
                answer: "ANSWER-TEXT".to_string(),
                target_tool: "Antigravity".to_string()
            }
        );
        // 질문을 고쳐 쓰면 돌려보낼 때 그 질문이 따라간다. 끈 자료는 글에서 빠진다.
        model.set_text(Task::Opinion, "  Is there a simpler way? ".to_string());
        model.toggle_share(Share::GitDiff);
        model.toggle_share(Share::Messages);
        let Some(Start::Opinion { text, link, .. }) = model.start(&rows, false, "paddock-1234abcd") else {
            panic!("expected an opinion start");
        };
        assert_eq!(link.question.as_deref(), Some("Is there a simpler way?"));
        assert!(!text.contains("<git_diff>") && !text.contains("<earlier_messages>"), "{text}");
        // 글로 넘기기: 표지가 없다.
        model.choose_task(Task::Handover);
        let rows = model.rows(&no_resting);
        let Some(Start::Handover { target, text }) = model.start(&rows, false, "paddock-1234abcd") else {
            panic!("expected a handover start");
        };
        assert_eq!(target.key, "agy:a1");
        assert!(text.contains("<next_step>") && !text.contains("Paddock ref"), "{text}");
    }

    #[test]
    fn test_the_shared_items_are_counted_from_what_was_read() {
        let mut model = ready_model();
        let labels =
            |model: &DialogModel| -> Vec<String> { model.shares().into_iter().map(|view| view.label).collect() };
        assert_eq!(labels(&model), ["Last 2 messages", "git diff (2 files)"]);
        model.choose_task(Task::Handover);
        assert_eq!(labels(&model), ["Last 4 messages", "git diff (2 files)"]);
        let mut one = DialogModel::new(origin(None), None, false);
        one.on_turns(TurnsRead {
            opinion: Some(Opinion {
                question: "q".to_string(),
                answer: "a".to_string(),
                earlier: vec![message(Speaker::User, "x")],
            }),
            ..TurnsRead::default()
        });
        one.on_git(Some(GitDiff { text: "d".to_string(), n_files: 1 }));
        assert_eq!(labels(&one), ["Last 1 message", "git diff (1 file)"]);
        one.on_git(None);
        assert_eq!(labels(&one), ["Last 1 message"]);
    }

    /// T27: 기본 CLI는 쉬는 터미널이 없으면 고를 수 없고, 있으면 그 터미널을 쓴다.
    #[test]
    fn test_a_default_cli_needs_a_resting_terminal() {
        let main = Scope::of_profile(&profile("c1", "claude", "Main", None));
        let mut model = DialogModel::new(origin(Some(main)), None, false);
        // 고를 수 있는 다른 행이 없으므로 못 고르는 기본 CLI의 안내가 남는다.
        model.on_accounts(vec![default_cli("agy")], SharePicks::default());
        model.on_turns(turns_read());
        model.on_git(None);
        let rows = model.rows(&no_resting);
        let agy = rows.iter().find(|row| row.provider == "agy").unwrap();
        assert!(!agy.can_pick);
        assert_eq!(agy.hint, "Open an Antigravity terminal in this folder first");
        let resting = |account: &Account| (account.listed.scope.provider == "agy").then(|| "agy".to_string());
        let rows = model.rows(&resting);
        let agy = rows.iter().find(|row| row.provider == "agy").unwrap();
        assert!(agy.can_pick && agy.is_chosen, "{agy:?}");
        assert_eq!(agy.hint, "Uses the open terminal agy");
    }

    #[test]
    fn test_the_blocked_reason_names_the_first_thing_to_wait_for() {
        let main = Scope::of_profile(&profile("c1", "claude", "Main", None));
        let mut model = DialogModel::new(origin(Some(main)), None, false);
        assert_eq!(model.readiness(&[], false), blocked(label::READING_ACCOUNTS));
        model.on_accounts(three_accounts(), SharePicks::default());
        let rows = model.rows(&no_resting);
        assert_eq!(model.readiness(&rows, false), blocked(label::READING_ANSWER));
        model.on_turns(turns_read());
        assert_eq!(model.readiness(&rows, false), blocked(label::READING_FOLDER));
        model.on_git(None);
        assert_eq!(model.readiness(&rows, false), Readiness::Ready);
        // 일하는 중이라 읽지 않은 기록은 늦게 와도 받지 않는다.
        let mut skipped = DialogModel::new(origin(None), None, true);
        skipped.on_turns(turns_read());
        assert_eq!(skipped.quote(), Quote::Empty);
    }

    #[test]
    fn test_the_remembered_target_is_chosen_first_and_saved_for_the_origin_tool() {
        let mut picks = SharePicks::default();
        picks.remember_target("claude", "claude:c2");
        let mut model = model_with(three_accounts(), picks);
        let rows = model.rows(&no_resting);
        assert_eq!(chosen(&rows), Some("claude:c2"));
        model.choose_target("agy:a1", &rows);
        let rows = model.rows(&no_resting);
        assert_eq!(model.picks_to_save(&rows).target("claude"), Some("agy:a1"));
        // 고를 수 없는 행은 눌러도 바뀌지 않는다.
        model.choose_task(Task::Handover);
        let rows = model.rows(&no_resting);
        model.choose_target("claude:c1", &rows);
        assert_eq!(chosen(&model.rows(&no_resting)), Some("agy:a1"));
    }

    fn continue_source(account_id: Option<&str>) -> SwitchSource {
        SwitchSource {
            provider: "claude".to_string(),
            runtime: Runtime::Native,
            wsl_distribution: None,
            account_id: account_id.map(str::to_string),
        }
    }

    /// 일하는 중에 연 창은 쉬는 중이 된 뒤 기록을 읽기 전까지 보낼 수 없고, 읽은 뒤에는 대화가 함께 간다.
    #[test]
    fn test_a_dialog_opened_while_busy_reads_the_record_once_the_terminal_rests() {
        let main = Scope::of_profile(&profile("c1", "claude", "Main", None));
        let mut model = DialogModel::new(origin(Some(main)), None, true);
        model.on_accounts(three_accounts(), SharePicks::default());
        model.on_git(Some(diff()));
        model.choose_task(Task::Handover);
        let rows = model.rows(&no_resting);
        assert!(!model.needs_turns_read(true), "still working: nothing to read yet");
        assert_eq!(model.readiness(&rows, true), blocked("Claude is still working. Wait for it to finish."));
        assert!(model.needs_turns_read(false));
        assert_eq!(model.readiness(&rows, false), blocked(label::READING_ANSWER));
        assert!(model.start(&rows, false, "paddock-0000abcd").is_none(), "sending waits for the read");
        model.begin_turns_read();
        assert!(!model.needs_turns_read(false), "the read starts only once");
        model.on_turns(turns_read());
        assert_eq!(model.readiness(&rows, false), Readiness::Ready);
        let Some(Start::Handover { text, .. }) = model.start(&rows, false, "paddock-0000abcd") else {
            panic!("expected a handover start");
        };
        assert!(text.contains("<conversation>"), "{text}");
    }

    /// 기본 CLI와 로그인이 같은 등록 계정도 일 넘기기에서 이어 열 수 있다.
    #[test]
    fn test_a_registered_account_with_the_default_logins_identity_can_be_continued() {
        let default_scope = Scope {
            linked: Some(Linked { id: "c1".to_string(), label: "Main".to_string() }),
            ..Scope::provider("claude")
        };
        let mut model = DialogModel::new(
            Origin { source: Some(continue_source(None)), ..origin(Some(default_scope)) },
            None,
            false,
        );
        model.on_accounts(three_accounts(), SharePicks::default());
        model.on_turns(turns_read());
        model.on_git(Some(diff()));
        model.choose_task(Task::Handover);
        let rows = model.rows(&no_resting);
        let same_login = rows.iter().find(|row| row.key == "claude:c1").unwrap();
        assert!(same_login.is_current && same_login.is_continue && same_login.can_pick, "{same_login:?}");
        // 등록 계정에서 연 터미널의 같은 계정은 이어 열 수 없다.
        let mut registered_origin = ready_model();
        registered_origin.choose_task(Task::Handover);
        let rows = registered_origin.rows(&no_resting);
        let current = rows.iter().find(|row| row.key == "claude:c1").unwrap();
        assert!(current.is_current && !current.is_continue && !current.can_pick, "{current:?}");
    }

    /// 이어 연 계정은 다음 의견 묻기의 기본 대상으로 기억하지 않는다.
    #[test]
    fn test_a_continued_account_is_not_remembered_as_the_opinion_target() {
        let main = Scope::of_profile(&profile("c1", "claude", "Main", None));
        let mut model =
            DialogModel::new(Origin { source: Some(continue_source(Some("c1"))), ..origin(Some(main)) }, None, false);
        model.on_accounts(three_accounts(), SharePicks::default());
        model.on_turns(turns_read());
        model.on_git(Some(diff()));
        model.choose_task(Task::Handover);
        let rows = model.rows(&no_resting);
        model.choose_target("claude:c2", &rows);
        let rows = model.rows(&no_resting);
        assert!(model.is_continue(&rows));
        assert_eq!(model.picks_to_save(&rows).target("claude"), None);
    }

    /// 폴더를 모르는 터미널에서도 이어 열기는 되고, 의견과 글로 넘기기는 이유와 함께 막힌다.
    #[test]
    fn test_an_unknown_folder_blocks_everything_but_continuing() {
        let main = Scope::of_profile(&profile("c1", "claude", "Main", None));
        let mut model = DialogModel::new(
            Origin { folder: String::new(), source: Some(continue_source(Some("c1"))), ..origin(Some(main)) },
            None,
            false,
        );
        model.on_accounts(three_accounts(), SharePicks::default());
        model.on_turns(turns_read());
        model.on_git(None);
        let rows = model.rows(&no_resting);
        assert_eq!(model.readiness(&rows, false), blocked(label::NO_FOLDER));
        model.choose_task(Task::Handover);
        let rows = model.rows(&no_resting);
        assert_eq!(model.readiness(&rows, false), blocked(label::NO_FOLDER));
        model.choose_target("claude:c2", &rows);
        let rows = model.rows(&no_resting);
        assert_eq!(model.readiness(&rows, false), Readiness::Ready);
        assert!(matches!(model.start(&rows, false, "paddock-0000abcd"), Some(Start::Continue { .. })));
    }

    /// 열린 목록은 고정 높이이고, 낮은 창에서는 창 높이의 절반으로 줄어든다.
    #[test]
    fn test_the_open_list_has_a_fixed_height_that_a_low_window_cuts_to_half() {
        assert_eq!(list_max_height(1000.0, 264.0), 264.0);
        assert_eq!(list_max_height(528.0, 264.0), 264.0);
        assert_eq!(list_max_height(400.0, 264.0), 200.0);
        assert_eq!(list_max_height(0.0, 264.0), 0.0);
    }

    #[test]
    fn test_a_pasted_image_and_copied_files_become_marked_paths_in_the_text() {
        assert_eq!(pasted_image_text("C:\\p\\paste-1.png"), "[image: C:\\p\\paste-1.png] ");
        let paths = ["C:\\a\\shot.PNG", "C:\\a\\notes.txt", "b.svg"].map(str::to_string);
        assert_eq!(
            pasted_paths_text(&paths).as_deref(),
            Some("[image: C:\\a\\shot.PNG] [file: C:\\a\\notes.txt] [image: b.svg] ")
        );
        assert_eq!(pasted_paths_text(&[]).as_deref(), Some(""));
        let broken = ["/ok.png".to_string(), "/a\nb.png".to_string()];
        assert_eq!(pasted_paths_text(&broken), None, "one path with a line break refuses all of them");
    }

    /// WSL 대상만 붙인 경로가 WSL 표기로 바뀌고, 지운 경로와 사용자가 직접 쓴 같은 모양의 글은 그대로다.
    #[test]
    fn test_only_the_pasted_paths_in_the_text_change_for_a_wsl_target() {
        let windows = "C:\\Users\\me\\shot.png".to_string();
        let unc = "\\\\wsl.localhost\\Ubuntu\\home\\me\\a.png".to_string();
        let paths = [windows.clone(), unc.clone()];
        let text = format!("look [image: {windows}] and [image: {unc}] but not D:\\typed\\x.png");
        assert_eq!(
            localized_text(&text, &paths, Runtime::Wsl),
            "look [image: /mnt/c/Users/me/shot.png] and [image: /home/me/a.png] but not D:\\typed\\x.png"
        );
        assert_eq!(localized_text(&text, &paths, Runtime::Native), text, "a native target keeps this computer's paths");
        // 사용자가 글에서 지운 경로는 바꿀 것이 없다.
        assert_eq!(localized_text("no paths left", &paths, Runtime::Wsl), "no paths left");
        assert_eq!(
            localized_text("한글 [image: C:\\a.png] 끝", &["C:\\a.png".to_string()], Runtime::Wsl),
            "한글 [image: /mnt/c/a.png] 끝"
        );
    }

    /// 한 경로가 다른 경로의 앞부분이어도 각자 제 경로로 바뀌고, 이미 바뀐 글은 다시 바뀌지 않는다.
    #[test]
    fn test_overlapping_pasted_paths_each_change_to_their_own_wsl_path() {
        let short = "C:\\img\\a.png".to_string();
        let long = "C:\\img\\a.png.png".to_string();
        let text = format!("[image: {long}] [image: {short}] [image: {long}]");
        let expected = "[image: /mnt/c/img/a.png.png] [image: /mnt/c/img/a.png] [image: /mnt/c/img/a.png.png]";
        assert_eq!(localized_text(&text, &[short.clone(), long.clone()], Runtime::Wsl), expected);
        assert_eq!(
            localized_text(&text, &[long, short], Runtime::Wsl),
            expected,
            "the order of the list does not matter"
        );
        // 바뀐 글 속 `/mnt/c/…`가 다른 붙인 경로와 겹쳐도 한 번만 바뀐다.
        let linux_like = "/mnt/c/img/a.png".to_string();
        assert_eq!(
            localized_text("[image: C:\\img\\a.png]", &["C:\\img\\a.png".to_string(), linux_like], Runtime::Wsl),
            "[image: /mnt/c/img/a.png]"
        );
    }

    fn wsl_agy() -> Account {
        let scope = Scope::of_profile(&profile("a2", "agy", "Work", Some("Ubuntu")));
        let listed = Listed { scope, runtime: Runtime::Wsl, distribution: Some("Ubuntu".to_string()) };
        Account {
            name: account_names(std::slice::from_ref(&listed)).remove(0),
            listed,
            open: Ok(()),
            is_folder_trusted: false,
        }
    }

    /// 글 칸에는 이 컴퓨터 표기가 남고, 보낼 글만 대상이 WSL일 때 바뀐다. 의견의 질문은 원래 터미널의 표기로 돌아온다.
    #[test]
    fn test_the_sent_text_uses_the_targets_paths_while_the_text_box_keeps_this_computers() {
        let path = "C:\\Users\\me\\shot.png".to_string();
        let question = format!("Is [image: {path}] a bug?");
        let build = |accounts: Vec<Account>, task: Task| {
            let mut model = model_with(accounts, SharePicks::default());
            model.choose_task(task);
            model.set_text(task, question.clone());
            model.add_pasted_paths(std::slice::from_ref(&path));
            model.add_pasted_paths(std::slice::from_ref(&path));
            model
        };
        let mut wsl = build(vec![registered("c1", "claude", "Main"), wsl_agy()], Task::Handover);
        let rows = wsl.rows(&no_resting);
        wsl.choose_target("agy:a2", &rows);
        let rows = wsl.rows(&no_resting);
        let Some(Start::Handover { text, .. }) = wsl.start(&rows, false, "paddock-0000abcd") else {
            panic!("expected a handover start");
        };
        assert!(text.contains("Is [image: /mnt/c/Users/me/shot.png] a bug?"), "{text}");
        assert_eq!(wsl.text(Task::Handover), question, "the text box keeps this computer's path");
        let native = build(three_accounts(), Task::Handover);
        let rows = native.rows(&no_resting);
        let Some(Start::Handover { text, .. }) = native.start(&rows, false, "paddock-0000abcd") else {
            panic!("expected a handover start");
        };
        assert!(text.contains(&question) && !text.contains("/mnt/c"), "{text}");
        let mut opinion = build(vec![registered("c1", "claude", "Main"), wsl_agy()], Task::Opinion);
        let rows = opinion.rows(&no_resting);
        opinion.choose_target("agy:a2", &rows);
        let rows = opinion.rows(&no_resting);
        let Some(Start::Opinion { text, link, .. }) = opinion.start(&rows, false, "paddock-0000abcd") else {
            panic!("expected an opinion start");
        };
        assert!(text.contains("/mnt/c/Users/me/shot.png"), "{text}");
        assert_eq!(link.question.as_deref(), Some(question.as_str()), "the origin terminal reads its own paths");
    }

    /// 붙여 넣은 그림을 저장하는 동안은 보낼 수 없고, 저장이 끝나면(성공이든 실패든) 풀린다.
    #[test]
    fn test_sending_waits_while_a_pasted_image_is_being_saved() {
        let mut model = ready_model();
        let rows = model.rows(&no_resting);
        assert_eq!(model.readiness(&rows, false), Readiness::Ready);
        model.begin_image_save();
        model.begin_image_save();
        assert_eq!(model.readiness(&rows, false), blocked(label::SAVING_IMAGE));
        assert!(model.start(&rows, false, "paddock-0000abcd").is_none());
        model.finish_image_save();
        assert_eq!(model.readiness(&rows, false), blocked(label::SAVING_IMAGE), "one save is still running");
        model.finish_image_save();
        model.finish_image_save();
        assert_eq!(model.readiness(&rows, false), Readiness::Ready, "an extra finish does not go below zero");
        assert_eq!(label::SAVING_IMAGE, "Saving the image\u{2026}");
    }

    /// 붙여넣기 안내는 보내기를 막지 않고, 막는 이유가 있으면 그 이유 뒤로 가려지며, 다음 붙여넣기에서 지워진다.
    #[test]
    fn test_a_paste_notice_never_blocks_sending_and_yields_to_a_blocking_reason() {
        let mut model = ready_model();
        model.set_paste_notice("Could not save the image: disk full".to_string());
        let rows = model.rows(&no_resting);
        assert_eq!(model.readiness(&rows, false), Readiness::Ready, "the notice does not block");
        assert!(model.start(&rows, false, "paddock-0000abcd").is_some());
        assert_eq!(model.paste_notice(), Some("Could not save the image: disk full"));
        // 막는 이유(여기서는 저장 중)는 `readiness`가 따로 알려, 아래 줄은 그 이유를 먼저 보인다.
        model.begin_image_save();
        assert_eq!(model.readiness(&rows, false), blocked(label::SAVING_IMAGE));
        model.clear_paste_notice();
        assert_eq!(model.paste_notice(), None);
    }

    /// 캡처의 아홉 계정: 지금 계정은 Claude · Main이고 도구마다 기본 CLI가 하나 있다.
    fn nine_accounts() -> Vec<Account> {
        vec![
            registered("c1", "claude", "Main"),
            registered("c2", "claude", "Second"),
            default_cli("claude"),
            registered("x1", "codex", "Main"),
            registered("x2", "codex", "second"),
            default_cli("codex"),
            registered("a1", "agy", "Main"),
            registered("a2", "agy", "7626"),
            default_cli("agy"),
        ]
    }

    fn names(rows: &[RowView]) -> Vec<&str> {
        rows.iter().map(|row| row.name.as_str()).collect()
    }

    /// 의견: 고를 수 없는 기본 CLI는 빠지고, 도구 순서는 뒤집되 도구 안은 등록 순서이며 지금 계정이 맨 뒤다. 기본 대상은 첫 다른 도구 계정이다.
    #[test]
    fn test_the_opinion_list_drops_unusable_defaults_and_orders_tools_reversed_with_the_current_account_last() {
        let model = model_with(nine_accounts(), SharePicks::default());
        let rows = model.rows(&no_resting);
        assert_eq!(
            names(&rows),
            [
                "Antigravity \u{b7} Main",
                "Antigravity \u{b7} 7626",
                "Codex \u{b7} Main",
                "Codex \u{b7} second",
                "Claude \u{b7} Second",
                "Claude \u{b7} Main"
            ]
        );
        assert!(rows.last().is_some_and(|row| row.is_current));
        assert_eq!(chosen(&rows), Some("agy:a1"));
    }

    /// 일 넘기기: 순서는 그대로(지금 계정이 맨 앞)이고 못 고르는 기본 CLI만 빠진다.
    #[test]
    fn test_the_handover_list_keeps_its_order_and_drops_unusable_defaults() {
        let mut model = model_with(nine_accounts(), SharePicks::default());
        model.choose_task(Task::Handover);
        let rows = model.rows(&no_resting);
        assert_eq!(
            names(&rows),
            [
                "Claude \u{b7} Main",
                "Claude \u{b7} Second",
                "Codex \u{b7} Main",
                "Codex \u{b7} second",
                "Antigravity \u{b7} Main",
                "Antigravity \u{b7} 7626"
            ]
        );
    }

    /// 쉬는 터미널이 있는 기본 CLI는 고를 수 있어 남고, 고를 행이 하나도 없으면 기본 CLI의 안내도 남는다. 등록 계정이 못 고르는 이유도 남는다.
    #[test]
    fn test_defaults_stay_when_they_can_be_picked_or_when_nothing_can() {
        let model = model_with(nine_accounts(), SharePicks::default());
        let open_codex_default = |account: &Account| (account.key() == "codex:default").then(|| "api".to_string());
        let rows = model.rows(&open_codex_default);
        assert!(rows.iter().any(|row| row.key == "codex:default" && row.can_pick), "{:?}", names(&rows));
        assert!(!rows.iter().any(|row| row.key == "agy:default"));
        // 고를 수 있는 행이 없으면 못 고르는 기본 CLI의 안내까지 모두 보인다.
        let mut none = DialogModel::new(origin(Some(Scope::provider("claude"))), None, false);
        none.on_accounts(vec![default_cli("claude"), default_cli("agy")], SharePicks::default());
        let rows = none.rows(&no_resting);
        assert_eq!(rows.len(), 2);
        // 못 여는 등록 계정은 이유와 함께 남는다.
        let mut unopenable = registered("a3", "agy", "Locked");
        unopenable.open = Err("Folder is not available".to_string());
        let model = model_with(
            vec![registered("c1", "claude", "Main"), unopenable, registered("x1", "codex", "Main")],
            SharePicks::default(),
        );
        let rows = model.rows(&no_resting);
        let locked = rows.iter().find(|row| row.key == "agy:a3").expect("the registered account stays");
        assert!(!locked.can_pick && locked.hint == "Folder is not available", "{locked:?}");
    }

    #[test]
    fn test_the_default_cli_hint_uses_an_before_a_vowel() {
        let model =
            model_with(vec![default_cli("claude"), default_cli("agy"), default_cli("codex")], SharePicks::default());
        let rows = model.rows(&no_resting);
        let hint = |key: &str| rows.iter().find(|row| row.key == key).map(|row| row.hint.as_str());
        assert_eq!(hint("agy:default"), Some("Open an Antigravity terminal in this folder first"));
        assert_eq!(hint("codex:default"), Some("Open a Codex terminal in this folder first"));
        assert_eq!(with_article("Claude"), "a Claude");
        assert_eq!(with_article("Opus"), "an Opus");
    }

    #[test]
    fn test_handover_includes_localized_transcript_path_when_sharing_messages() {
        let mut model =
            DialogModel::new(origin(Some(Scope::of_profile(&profile("c1", "claude", "Main", None)))), None, false);
        model.on_accounts(vec![registered("c1", "claude", "Main"), wsl_agy()], SharePicks::default());
        model.on_git(None);
        model.choose_task(Task::Handover);
        let mut read = turns_read();
        read.transcript_path = Some("C:\\Users\\me\\.claude\\projects\\p\\s.jsonl".to_string());
        model.on_turns(read);
        let rows = model.rows(&no_resting);
        let Start::Handover { text, .. } = model.start(&rows, false, "m").expect("handover") else {
            panic!("expected handover");
        };
        assert!(text.contains("/mnt/c/Users/me/.claude/projects/p/s.jsonl"), "{text}");
        // 대화 공유 체크를 끄면 원본 파일 경로도 빠진다.
        model.toggle_share(Share::Messages);
        let Start::Handover { text, .. } = model.start(&rows, false, "m").expect("handover") else {
            panic!("expected handover");
        };
        assert!(!text.contains("Full transcript file"), "{text}");
    }

    #[test]
    fn test_open_tabs_appear_for_opinion_and_start_read_only_fork() {
        let mut model =
            DialogModel::new(origin(Some(Scope::of_profile(&profile("a1", "agy", "Main", None)))), None, false);
        model.on_accounts(vec![registered("c1", "claude", "Main")], SharePicks::default());
        model.on_git(None);
        model.on_turns(turns_read());
        model.set_open_tabs(vec![OpenTab {
            terminal_id: 42,
            name: "paddock-review".to_string(),
            provider: "claude".to_string(),
            account_label: "Main".to_string(),
            is_resting: false,
        }]);
        let rows = model.rows(&no_resting);
        assert_eq!(rows[0].key, "open:42");
        assert_eq!(rows[0].open_terminal_id, Some(42));
        assert!(rows[0].can_pick);
        model.choose_target("open:42", &rows);
        let rows = model.rows(&no_resting);
        // 열린 탭 ID는 디스크 기억에 남기지 않는다.
        assert_eq!(model.picks_to_save(&rows).target("agy"), None);
        let Start::ForkOpinion { open_tab, text } = model.start(&rows, false, "m").expect("fork opinion") else {
            panic!("expected ForkOpinion");
        };
        assert_eq!(open_tab.terminal_id, 42);
        assert!(!text.is_empty());
    }

    #[test]
    fn test_auto_check_starts_while_origin_busy_with_optional_criteria() {
        let mut model =
            DialogModel::new(origin(Some(Scope::of_profile(&profile("a1", "agy", "Main", None)))), None, true);
        model.on_accounts(vec![registered("c1", "claude", "Main")], SharePicks::default());
        model.set_open_tabs(vec![OpenTab {
            terminal_id: 7,
            name: "claude-reviewer".to_string(),
            provider: "claude".to_string(),
            account_label: "Main".to_string(),
            is_resting: false,
        }]);
        model.choose_task(Task::AutoCheck);
        let rows = model.rows(&no_resting);
        // 작업자가 일하는 중이고 글 칸이 비어 있어도 Auto-check는 바로 시작할 수 있다.
        assert_eq!(model.readiness(&rows, true), Readiness::Ready);
        let Start::AutoCheck { open_tab, target, criteria } = model.start(&rows, true, "m").expect("auto check") else {
            panic!("expected AutoCheck");
        };
        assert_eq!(open_tab.map(|t| t.terminal_id), Some(7));
        assert_eq!(target, None);
        assert_eq!(criteria, None);
    }
}
