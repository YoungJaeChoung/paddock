//! 설정 파일 글(주석·끝 쉼표가 섞인 JSON)을 읽는 규칙: 두 설정 파일의 값 합치기, 설정 키 이름, 화면 모양·기본 셸 같은 값 해석.
//!
//! 앱과 데몬이 같은 규칙으로 읽는다. 네이티브 설정 파일에 값이 있으면 그 값이, 없으면 기존 앱 설정 파일의 값이 기본값이다.
//! 사용자가 손으로 고치는 파일이라 읽을 때 주석과 끝 쉼표를 허용하고, 파일이 없거나 깨져도 읽기는 실패하지 않는다.
use serde_json::{Map, Value};

use crate::key_chord::KeyChord;
use crate::key_encoding::ShortcutScheme;
use crate::theme::Mode;

/// 설정 키 이름. 기존 앱과 같은 이름이다.
pub mod key {
    /// 앱을 다시 열 때 지난 터미널을 되살릴지(`always`·`never`).
    pub const RESTORE_ON_RESTART: &str = "paddock.terminal.restoreOnRestart";
    /// 창을 닫을 때 열린 터미널을 어떻게 할지(`ask`·`keep`·`stop`).
    pub const ON_QUIT: &str = "paddock.backend.onQuit";
    /// 화면 배율 단계(배율 = 1.2의 단계 거듭제곱).
    pub const ZOOM_LEVEL: &str = "window.zoomLevel";
    /// 색 테마 이름.
    pub const COLOR_THEME: &str = "workbench.colorTheme";
    /// 에이전트가 오래 일하다 끝났을 때 소리를 낼지(기본 켬).
    pub const AGENT_DONE_SOUND: &str = "paddock.agentDoneSound";
    /// 계정 터미널에서 여는 에이전트의 권한 확인 방식(`ask`·`allowSkip`·`skip`).
    pub const AGENT_PERMISSIONS: &str = "paddock.agents.permissions";
    /// 창 틀(사이드바·탭·상태 줄) 글꼴. 비어 있으면 시스템 기본이다.
    pub const INTERFACE_FONT_FAMILY: &str = "paddock.interfaceFontFamily";
    /// 터미널 글꼴 목록(CSS 글꼴 목록 글자).
    pub const TERMINAL_FONT_FAMILY: &str = "terminal.integrated.fontFamily";
    pub const TERMINAL_FONT_SIZE: &str = "terminal.integrated.fontSize";
    /// 운영체제별 기본 셸 프로필 이름.
    pub const DEFAULT_PROFILE_WINDOWS: &str = "terminal.integrated.defaultProfile.windows";
    pub const DEFAULT_PROFILE_LINUX: &str = "terminal.integrated.defaultProfile.linux";
    pub const DEFAULT_PROFILE_MACOS: &str = "terminal.integrated.defaultProfile.osx";
    /// 파일 목록에서 숨길 이름 패턴(패턴 → 켬/끔).
    pub const FILES_EXCLUDE: &str = "files.exclude";
    /// Work 목록과 파일 목록이 한 단계 안쪽마다 들여쓰는 폭(px, 100% 배율 기준).
    pub const SIDEBAR_INDENT: &str = "paddock.sidebarIndent";
    /// 터미널에서 마우스로 글자를 고르면 바로 클립보드에 복사할지(기본 켬).
    pub const COPY_ON_SELECTION: &str = "terminal.integrated.copyOnSelection";
    /// 상태 줄에 Claude 사용량 묶음을 보일지(기본 켬). 끄면 묶음만 숨긴다.
    pub const STATUS_BAR_CLAUDE: &str = "paddock.statusBar.claude";
    /// 상태 줄에 Codex 사용량 묶음을 보일지(기본 켬).
    pub const STATUS_BAR_CODEX: &str = "paddock.statusBar.codex";
    /// 상태 줄에 Antigravity 사용량 묶음을 보일지(기본 켬).
    pub const STATUS_BAR_AGY: &str = "paddock.statusBar.agy";
    /// 상태 줄에 Memory 묶음을 보일지(기본 켬).
    pub const STATUS_BAR_MEMORY: &str = "paddock.statusBar.memory";
    /// 메모리가 부족할 때 Claude Code 에이전트에게 알리는 훅을 Paddock 전용 Claude 설정에 넣을지(기본 끔).
    pub const MEMORY_NOTICE: &str = "paddock.agents.memoryNotice";
    /// 메모리 안내를 붙이는 가용 메모리 기준(MB, 기본 4096). 0이면 늘 조용하다.
    pub const MEMORY_NOTICE_MINIMUM_MB: &str = "paddock.agents.memoryNoticeMinimumMb";
    /// Windows 앱의 WSL 터미널에서 Claude Code가 작업 중·입력 대기·끝남을 알리게 하는 상태 훅을 Paddock 전용 Claude 설정에 넣을지(기본 켬).
    pub const AGENT_STATUS_HOOK: &str = "paddock.agents.statusHook";
    /// WSL 일반 터미널의 `claude`가 Paddock 실행 래퍼를 거치게 `~/.bashrc`에 줄을 넣을지(`ask`·`on`·`off`, 기본 `ask`).
    pub const WSL_CLAUDE_LAUNCHER: &str = "paddock.wsl.claudeLauncher";
    /// 고친 파일을 자동으로 저장할지(`off`이면 끔, 그 밖의 값이나 없으면 켬).
    pub const FILES_AUTO_SAVE: &str = "files.autoSave";
    /// 마지막으로 고친 뒤 자동 저장하기까지 기다리는 시간(밀리초, 기본 1000).
    pub const FILES_AUTO_SAVE_DELAY: &str = "files.autoSaveDelay";
    /// 편집기가 긴 줄을 창 폭에서 줄 바꿈할지(`off`이면 가로로 스크롤, 그 밖의 값이나 없으면 줄 바꿈).
    pub const EDITOR_WORD_WRAP: &str = "editor.wordWrap";
    /// 원격이 있는 저장소를 3분마다 자동으로 fetch할지(기본 켬, 기존 앱과 같은 키).
    pub const GIT_AUTOFETCH: &str = "git.autofetch";
    /// 폰 원격(Tailscale) 게이트웨이를 켤지(기본 끔).
    pub const REMOTE_ENABLED: &str = "paddock.remote.enabled";
    /// `tailscale serve`가 여는 HTTPS 포트(기본 8443).
    pub const REMOTE_HTTPS_PORT: &str = "paddock.remote.httpsPort";
    /// 기다리는 터미널로 가는 단축키(`ctrl+tab` 꼴, 기본 `ctrl+tab`).
    pub const NEXT_WAITING_SHORTCUT: &str = "paddock.shortcuts.nextWaiting";
}

/// 빠른 설정이 받아들이는 값의 범위.
pub mod limit {
    pub const FONT_SIZE_MIN: u32 = 10;
    pub const FONT_SIZE_MAX: u32 = 24;
    /// 터미널 글꼴 크기 기본값(설정이 없거나 숫자가 아닐 때).
    pub const FONT_SIZE_DEFAULT: u32 = 14;
    pub const ZOOM_MIN: f64 = -3.0;
    pub const ZOOM_MAX: f64 = 4.0;
    pub const SIDEBAR_INDENT_MIN: u32 = 6;
    pub const SIDEBAR_INDENT_MAX: u32 = 24;
    /// 사이드바 들여쓰기 기본값(설정이 없거나 숫자가 아닐 때).
    pub const SIDEBAR_INDENT_DEFAULT: u32 = 12;
    /// 메모리 안내 기준(MB)의 기본값·한 칸·상한(빠른 설정 ± 단추).
    pub const MEMORY_NOTICE_MB_DEFAULT: u32 = 4096;
    pub const MEMORY_NOTICE_MB_STEP: u32 = 512;
    pub const MEMORY_NOTICE_MB_MAX: u32 = 65536;
    /// 자동 저장 대기 시간(밀리초)의 기본값·하한·상한. 기존 앱의 `files.autoSaveDelay` 기본값과 같다.
    pub const AUTO_SAVE_DELAY_MS_DEFAULT: u64 = 1000;
    pub const AUTO_SAVE_DELAY_MS_MIN: u64 = 100;
    pub const AUTO_SAVE_DELAY_MS_MAX: u64 = 60_000;
    /// 폰 원격(Tailscale) `serve` HTTPS 포트의 기본값.
    pub const REMOTE_HTTPS_PORT_DEFAULT: u16 = 8443;
}

/// `files.exclude` 설정이 없을 때 숨기는 패턴. 기존 앱 번들 설정의 기본값과 같다.
const DEFAULT_FILES_EXCLUDE: [&str; 7] =
    ["**/.git", "**/.svn", "**/.hg", "**/CVS", "**/.DS_Store", "**/Thumbs.db", "**/__pycache__"];

/// 터미널 글꼴로 쓸 수 있는 글꼴 이름 뒤에 붙여 쓰는 한글·기본 글꼴 목록(기존 앱이 쓰는 값과 같다).
const TERMINAL_FONT_FALLBACKS: &str = "'Malgun Gothic', 'Apple SD Gothic Neo', 'Noto Sans Mono CJK KR', monospace";

/// 글꼴 목록에서 특정 글꼴이 아닌 CSS 일반 이름.
const GENERIC_FAMILIES: [&str; 8] =
    ["monospace", "sans-serif", "serif", "cursive", "fantasy", "system-ui", "ui-monospace", "ui-sans-serif"];

/// 이 운영체제의 기본 셸 프로필 설정 키.
pub fn default_profile_key() -> &'static str {
    if cfg!(windows) {
        key::DEFAULT_PROFILE_WINDOWS
    } else if cfg!(target_os = "macos") {
        key::DEFAULT_PROFILE_MACOS
    } else {
        key::DEFAULT_PROFILE_LINUX
    }
}

/// 기본 셸 프로필 이름이 가리키는 셸.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileShell {
    /// 데몬에 넘기는 셸 이름(`powershell`·`cmd`·`gitbash`·`wsl`·`bash`).
    pub shell: &'static str,
    /// `shell`이 `wsl`일 때의 배포판 이름. None이면 이 컴퓨터의 기본 배포판이다.
    pub wsl_distribution: Option<String>,
}

/// 기존 앱의 기본 셸 프로필 id를 네이티브 셸 이름으로 바꾼다. 모르는 id면 None이다(호출자가 기본 셸을 쓴다).
///
/// id는 기존 앱 설정의 프로필 이름 그대로 대소문자까지 맞아야 한다. `WSL`은 이 컴퓨터의 기본 배포판(배포판 미지정)이고,
/// `WSL:<배포판>`은 기본이 아닌 배포판을 가리킨다.
///
/// Examples
/// --------
/// | 프로필 id          | 결과                          |
/// |--------------------|-------------------------------|
/// | `PowerShell`       | `powershell`                  |
/// | `Command Prompt`   | `cmd`                         |
/// | `Git Bash`         | `gitbash`                     |
/// | `WSL`              | `wsl`, 배포판 미지정          |
/// | `WSL:Debian`       | `wsl`, 배포판 `Debian`        |
/// | `bash`·`SHELL`     | `bash`                        |
/// | `fish`·`WSL:`·빈 글자 | None                       |
pub fn shell_of_profile(name: &str) -> Option<ProfileShell> {
    let name = name.trim();
    let plain = |shell: &'static str| Some(ProfileShell { shell, wsl_distribution: None });
    match name {
        "PowerShell" => plain("powershell"),
        "Command Prompt" => plain("cmd"),
        "Git Bash" => plain("gitbash"),
        "bash" | "SHELL" => plain("bash"),
        "WSL" => plain("wsl"),
        _ => name
            .strip_prefix("WSL:")
            .map(str::trim)
            .filter(|distribution| !distribution.is_empty())
            .map(|distribution| ProfileShell { shell: "wsl", wsl_distribution: Some(distribution.to_string()) }),
    }
}

/// 네이티브 셸 이름을 기존 앱의 기본 셸 프로필 id로 바꾼다(`shell_of_profile`의 반대).
///
/// 기존 앱은 기본 배포판을 `WSL`로, 그 밖의 배포판을 `WSL:<배포판>`으로 부르므로 이 컴퓨터의 기본 배포판
/// (`default_distribution`)을 받아 구분한다.
///
/// Examples
/// --------
/// | 셸              | 배포판   | 기본 배포판 | 결과             |
/// |-----------------|----------|-------------|------------------|
/// | `powershell`    | -        | -           | `PowerShell`     |
/// | `gitbash`       | -        | -           | `Git Bash`       |
/// | `wsl`           | `Ubuntu` | `Ubuntu`    | `WSL`            |
/// | `wsl`           | `Debian` | `Ubuntu`    | `WSL:Debian`     |
/// | `bash`          | -        | -           | `bash`           |
pub fn profile_of_shell(
    shell: &str,
    wsl_distribution: Option<&str>,
    default_distribution: Option<&str>,
) -> String {
    match (shell, wsl_distribution) {
        ("powershell", _) => "PowerShell".to_string(),
        ("cmd", _) => "Command Prompt".to_string(),
        ("gitbash", _) => "Git Bash".to_string(),
        ("wsl", Some(distribution)) if Some(distribution) != default_distribution => format!("WSL:{distribution}"),
        ("wsl", _) => "WSL".to_string(),
        (other, _) => other.to_string(),
    }
}

/// CSS 글꼴 목록 글자(`'Consolas', 'Malgun Gothic', monospace`)에서 첫 번째 글꼴 이름. 일반 이름(`monospace` 등)뿐이면 None이다.
///
/// Examples
/// --------
/// | 입력                                 | 결과          |
/// |--------------------------------------|---------------|
/// | `'Consolas', 'Malgun Gothic', monospace` | `Consolas` |
/// | `DejaVu Sans Mono, monospace`        | `DejaVu Sans Mono` |
/// | `monospace`                          | None          |
pub fn first_font_family(list: &str) -> Option<String> {
    list.split(',')
        .map(|part| part.trim().trim_matches(|c| c == '\'' || c == '"').trim())
        .find(|name| !name.is_empty() && !GENERIC_FAMILIES.contains(&name.to_lowercase().as_str()))
        .map(str::to_string)
}

/// 터미널 글꼴 설정에 쓰는 글꼴 목록 글자: 고른 글꼴 뒤에 한글·기본 글꼴을 붙인다.
pub fn terminal_font_setting(family: &str) -> String {
    format!("'{family}', {TERMINAL_FONT_FALLBACKS}")
}

/// 터미널 글꼴 크기를 `delta`만큼 바꾼 값. 범위 밖으로 나가지 않는다.
pub fn step_font_size(
    size: u32,
    delta: i32,
) -> u32 {
    size.saturating_add_signed(delta).clamp(limit::FONT_SIZE_MIN, limit::FONT_SIZE_MAX)
}

/// 사이드바 들여쓰기를 `delta`만큼 바꾼 값. 범위 밖으로 나가지 않는다.
pub fn step_sidebar_indent(
    indent: u32,
    delta: i32,
) -> u32 {
    indent.saturating_add_signed(delta).clamp(limit::SIDEBAR_INDENT_MIN, limit::SIDEBAR_INDENT_MAX)
}

/// 메모리 안내 기준(MB)을 `delta`칸(한 칸 512 MB)만큼 바꾼 값. 0~65536 밖으로 나가지 않는다.
///
/// Examples
/// --------
/// | 현재  | delta | 결과  |
/// |-------|-------|-------|
/// | 4096  | 1     | 4608  |
/// | 4096  | -1    | 3584  |
/// | 0     | -1    | 0     |
/// | 65536 | 1     | 65536 |
pub fn step_memory_notice_mb(
    minimum_mb: u32,
    delta: i32,
) -> u32 {
    let step = i64::from(limit::MEMORY_NOTICE_MB_STEP);
    (i64::from(minimum_mb) + i64::from(delta) * step).clamp(0, i64::from(limit::MEMORY_NOTICE_MB_MAX)) as u32
}

/// 화면 배율 단계를 `delta`만큼 바꾼 값. 소수 단계는 먼저 반올림하고 범위 밖으로 나가지 않는다.
pub fn step_zoom_level(
    level: f64,
    delta: i32,
) -> f64 {
    (level.round() + f64::from(delta)).clamp(limit::ZOOM_MIN, limit::ZOOM_MAX)
}

/// 창 모양에 관한 설정 값 묶음.
#[derive(Clone, Debug, PartialEq)]
pub struct Appearance {
    pub mode: Mode,
    pub zoom_level: f64,
    pub terminal_font_size: u32,
    /// 터미널 주 글꼴. 없으면 플랫폼 기본이다.
    pub terminal_font_family: Option<String>,
    /// 창 틀 글꼴. 없으면 플랫폼 기본이다.
    pub interface_font_family: Option<String>,
    /// Work 목록과 파일 목록의 한 단계 들여쓰기(px, 100% 배율 기준).
    pub sidebar_indent: u32,
    /// 터미널에서 고른 글자를 바로 복사한다.
    pub copy_on_selection: bool,
}

/// 다시 열 때 지난 터미널을 되살릴지.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreOnRestart {
    Always,
    Never,
}

/// 주석과 끝 쉼표를 지운다. 문자열 안의 `//`(예: URL)와 `,}`는 그대로 둔다.
///
/// Examples
/// --------
/// | 입력                        | 결과                    |
/// |-----------------------------|-------------------------|
/// | `{"a": 1, // 설명` + 줄바꿈 + `}` | 주석과 끝 쉼표가 빠진 JSON |
/// | `{"u": "http://x",}`        | `{"u": "http://x"}`     |
pub fn strip_jsonc(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if in_string {
            out.push(c);
            if c == '\\' {
                if let Some(escaped) = next {
                    out.push(escaped);
                    i += 1;
                }
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
            out.push(c);
        } else if c == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            out.push('\n');
        } else if c == '/' && next == Some('*') {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 1;
        } else {
            out.push(c);
        }
        i += 1;
    }
    remove_trailing_commas(&out)
}

/// 닫는 괄호 앞의 쉼표를 지운다(문자열 밖에서만).
fn remove_trailing_commas(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    for (i, c) in chars.iter().enumerate() {
        let mut keep = true;
        if in_string {
            if *c == '"' && chars[..i].iter().rev().take_while(|b| **b == '\\').count() % 2 == 0 {
                in_string = false;
            }
        } else if *c == '"' {
            in_string = true;
        } else if *c == ',' {
            let following = chars[i + 1..].iter().find(|next| !next.is_whitespace());
            keep = !matches!(following, Some('}') | Some(']'));
        }
        if keep {
            out.push(*c);
        }
    }
    out
}

/// 설정 파일 내용을 키-값 모음으로 읽는다. 객체가 아니거나 깨졌으면 빈 모음이다.
pub fn parse_settings(text: &str) -> Map<String, Value> {
    try_parse_settings(text).unwrap_or_default()
}

/// 설정 파일 내용을 키-값 모음으로 읽는다. 깨졌거나 객체가 아니면 None이고, 비어 있는 글자는 빈 모음이다.
/// 파일에 다시 쓰기 전에 깨진 파일의 다른 설정을 잃지 않게 구분하려고 쓴다.
///
/// Examples
/// --------
/// | 내용                         | 결과               |
/// |------------------------------|--------------------|
/// | (빈 글자)·공백               | 빈 모음            |
/// | `{ "a": 1, // 메모 }`        | `a` 하나           |
/// | `{ "a": 1, oops`·`[1]`       | None               |
pub fn try_parse_settings(text: &str) -> Option<Map<String, Value>> {
    let stripped = strip_jsonc(text);
    if stripped.trim().is_empty() {
        Some(Map::new())
    } else {
        match serde_json::from_str::<Value>(&stripped) {
            Ok(Value::Object(map)) => Some(map),
            _ => None,
        }
    }
}

/// WSL 일반 터미널의 `claude` 실행 래퍼 설정. `Ask`는 아직 묻지 않았다는 뜻이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WslClaudeLauncherSetting {
    Ask,
    On,
    Off,
}

impl WslClaudeLauncherSetting {
    /// 설정 파일에 쓰는 글자.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::On => "on",
            Self::Off => "off",
        }
    }
}

/// 두 설정 파일의 내용.
#[derive(Debug, Default)]
pub struct SettingValues {
    native: Map<String, Value>,
    legacy: Map<String, Value>,
}

impl SettingValues {
    /// 파일 내용 두 개(네이티브, 기존 앱)에서 만든다. 파일이 없으면 빈 글자를 준다.
    pub fn from_texts(
        native: &str,
        legacy: &str,
    ) -> Self {
        Self { native: parse_settings(native), legacy: parse_settings(legacy) }
    }

    /// 키의 값. 네이티브 파일에 있으면 그 값이고, 없으면 기존 앱 파일의 값이다.
    pub fn get(
        &self,
        key: &str,
    ) -> Option<&Value> {
        self.native.get(key).or_else(|| self.legacy.get(key))
    }

    /// 화면 배율 단계. 설정이 없거나 숫자가 아니면 0이다.
    pub fn zoom_level(&self) -> f64 {
        self.get(key::ZOOM_LEVEL).and_then(Value::as_f64).unwrap_or(0.0)
    }

    /// 색 테마 이름.
    pub fn color_theme(&self) -> Option<&str> {
        self.get(key::COLOR_THEME).and_then(Value::as_str)
    }

    /// 에이전트 완료 소리를 낼지. 설정이 없거나 불리언이 아니면 켠다.
    pub fn agent_done_sound(&self) -> bool {
        self.get(key::AGENT_DONE_SOUND).and_then(Value::as_bool).unwrap_or(true)
    }

    /// 기다리는 터미널로 가는 단축키. 설정이 없거나 문자열이 아니거나, 읽을 수 없거나 이 운영체제에서 받을 수 없거나 누를 수 없는 키면 기본값이다.
    ///
    /// Examples
    /// --------
    /// | 설정 값                  | 결과       |
    /// |--------------------------|------------|
    /// | (없음)·`3`               | `ctrl+tab` |
    /// | `"F8"`                   | `f8`       |
    /// | `"j"`·`"ctrl+c"`·`"x+y"` | `ctrl+tab` |
    pub fn next_waiting_shortcut(&self) -> KeyChord {
        self.get(key::NEXT_WAITING_SHORTCUT)
            .and_then(Value::as_str)
            .and_then(|text| KeyChord::parse(text).ok())
            .filter(|chord| chord.check(ShortcutScheme::NATIVE).is_ok())
            // 직접 눌러 저장한 값은 눌린 키 이름 그대로라 걸리지 않고, 손으로 쓴 눌리지 않는 조합만 걸린다.
            .filter(|chord| chord.is_pressable(cfg!(any(windows, target_os = "macos"))))
            .unwrap_or_default()
    }

    /// 터미널 글꼴 크기. 범위(10~24) 밖은 가까운 끝으로 맞추고, 설정이 없거나 숫자가 아니면 14다.
    pub fn terminal_font_size(&self) -> u32 {
        self.get(key::TERMINAL_FONT_SIZE)
            .and_then(Value::as_f64)
            .map_or(limit::FONT_SIZE_DEFAULT, |size| size.round() as u32)
            .clamp(limit::FONT_SIZE_MIN, limit::FONT_SIZE_MAX)
    }

    /// 사이드바 들여쓰기(px). 범위(6~24) 밖은 가까운 끝으로 맞추고, 설정이 없거나 숫자가 아니거나 0이면 12다.
    ///
    /// Examples
    /// --------
    /// | 설정 값 | 결과 |
    /// |---------|------|
    /// | (없음)  | 12   |
    /// | 20      | 20   |
    /// | 3 · 99  | 6 · 24 |
    /// | 0 · `"wide"` | 12 |
    pub fn sidebar_indent(&self) -> u32 {
        self.get(key::SIDEBAR_INDENT)
            .and_then(Value::as_f64)
            .filter(|indent| indent.is_finite() && *indent != 0.0)
            .map_or(limit::SIDEBAR_INDENT_DEFAULT, |indent| indent.round() as u32)
            .clamp(limit::SIDEBAR_INDENT_MIN, limit::SIDEBAR_INDENT_MAX)
    }

    /// 터미널에서 고른 글자를 바로 복사할지. 설정이 `false`일 때만 끄고, 없거나 불리언이 아니면 켠다(기존 앱의 기본값과 같다).
    pub fn copy_on_selection(&self) -> bool {
        self.get(key::COPY_ON_SELECTION).and_then(Value::as_bool).unwrap_or(true)
    }

    /// 자동 저장을 쓸지. 설정이 `"off"`일 때만 끄고, 없거나 다른 값이면 켠다(기존 앱의 기본은 `afterDelay`).
    ///
    /// Examples
    /// --------
    /// | 설정 값            | 결과  |
    /// |--------------------|-------|
    /// | (없음)             | true  |
    /// | `"afterDelay"`     | true  |
    /// | `"off"`            | false |
    /// | `false`·`3`        | true  |
    pub fn auto_save(&self) -> bool {
        self.get(key::FILES_AUTO_SAVE).and_then(Value::as_str) != Some("off")
    }

    /// 자동 저장 대기 시간(밀리초). 범위(100~60000) 밖은 가까운 끝으로 맞추고, 설정이 없거나 숫자가 아니면 1000이다.
    ///
    /// Examples
    /// --------
    /// | 설정 값        | 결과  |
    /// |----------------|-------|
    /// | (없음)·`"x"`   | 1000  |
    /// | `2500`         | 2500  |
    /// | `5`·`999999`   | 100·60000 |
    pub fn auto_save_delay_ms(&self) -> u64 {
        self.get(key::FILES_AUTO_SAVE_DELAY)
            .and_then(Value::as_f64)
            .filter(|delay| delay.is_finite())
            .map_or(limit::AUTO_SAVE_DELAY_MS_DEFAULT, |delay| delay.round().max(0.0) as u64)
            .clamp(limit::AUTO_SAVE_DELAY_MS_MIN, limit::AUTO_SAVE_DELAY_MS_MAX)
    }

    /// 편집기가 긴 줄을 줄 바꿈할지. 설정이 `"off"`나 `false`일 때만 끄고, 없거나 다른 값이면 켠다.
    ///
    /// Examples
    /// --------
    /// | 설정 값     | 결과  |
    /// |-------------|-------|
    /// | (없음)      | true  |
    /// | `"on"`      | true  |
    /// | `"off"`·`false` | false |
    /// | `"bounded"` | true  |
    pub fn word_wrap(&self) -> bool {
        match self.get(key::EDITOR_WORD_WRAP) {
            Some(Value::String(mode)) => mode != "off",
            Some(Value::Bool(wrap)) => *wrap,
            _ => true,
        }
    }

    /// 상태 줄 항목(`key::STATUS_BAR_*`)을 보일지. 설정이 없거나 불리언이 아니면 켠다.
    ///
    /// Examples
    /// --------
    /// | 설정 값            | 결과  |
    /// |--------------------|-------|
    /// | (없음)             | true  |
    /// | `false`            | false |
    /// | `"no"`             | true  |
    pub fn status_item(
        &self,
        item_key: &str,
    ) -> bool {
        self.get(item_key).and_then(Value::as_bool).unwrap_or(true)
    }

    /// 메모리 안내를 켰는지. 설정이 없거나 불리언이 아니면 끈다.
    pub fn memory_notice(&self) -> bool {
        self.get(key::MEMORY_NOTICE).and_then(Value::as_bool).unwrap_or(false)
    }

    /// 에이전트 상태 훅을 켰는지. 설정이 없거나 불리언이 아니면 켠다(기본 켬).
    pub fn agent_status_hook(&self) -> bool {
        self.get(key::AGENT_STATUS_HOOK).and_then(Value::as_bool).unwrap_or(true)
    }

    /// 메모리 안내의 가용 메모리 기준(MB). 숫자가 아니거나 음수이면 기본 4096이고, 소수는 내린다.
    ///
    /// Examples
    /// --------
    /// | 설정 값   | 결과 |
    /// |-----------|------|
    /// | (없음)    | 4096 |
    /// | `2048`    | 2048 |
    /// | `1.9`     | 1    |
    /// | `-5`·`"x"`| 4096 |
    pub fn memory_notice_minimum_mb(&self) -> u32 {
        self.get(key::MEMORY_NOTICE_MINIMUM_MB)
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && *value >= 0.0)
            .map_or(limit::MEMORY_NOTICE_MB_DEFAULT, |value| value.floor().min(u32::MAX as f64) as u32)
    }

    /// WSL `claude` 실행 래퍼 설정(`ask`·`on`·`off`). 없거나 모르는 값이면 `ask`다.
    pub fn wsl_claude_launcher(&self) -> WslClaudeLauncherSetting {
        match self.get(key::WSL_CLAUDE_LAUNCHER).and_then(Value::as_str) {
            Some("on") => WslClaudeLauncherSetting::On,
            Some("off") => WslClaudeLauncherSetting::Off,
            _ => WslClaudeLauncherSetting::Ask,
        }
    }

    /// 이 운영체제의 기본 셸 프로필 이름. 없거나 문자열이 아니면 None이다.
    pub fn default_profile(&self) -> Option<&str> {
        self.get(default_profile_key()).and_then(Value::as_str)
    }

    /// 파일 목록 숨김 패턴과 켬/끔. 기본 일곱 패턴 위에 설정 값을 덮어쓴다(설정에서 `false`로 끄면 그 패턴만 빠진다).
    /// 값이 불리언이 아닌 항목은 건너뛴다.
    pub fn files_exclude(&self) -> Vec<(String, bool)> {
        let mut patterns: Vec<(String, bool)> =
            DEFAULT_FILES_EXCLUDE.iter().map(|pattern| (pattern.to_string(), true)).collect();
        if let Some(Value::Object(configured)) = self.get(key::FILES_EXCLUDE) {
            for (pattern, on) in configured.iter().filter_map(|(pattern, on)| Some((pattern, on.as_bool()?))) {
                match patterns.iter_mut().find(|(existing, _)| existing == pattern) {
                    Some(existing) => existing.1 = on,
                    None => patterns.push((pattern.clone(), on)),
                }
            }
        }
        patterns
    }

    /// 화면 모양 설정(테마·배율·글꼴)을 한 번에 읽는다.
    pub fn appearance(&self) -> Appearance {
        Appearance {
            mode: Mode::from_theme_name(self.color_theme()),
            zoom_level: self.zoom_level(),
            terminal_font_size: self.terminal_font_size(),
            terminal_font_family: self
                .get(key::TERMINAL_FONT_FAMILY)
                .and_then(Value::as_str)
                .and_then(first_font_family),
            interface_font_family: self
                .get(key::INTERFACE_FONT_FAMILY)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string),
            sidebar_indent: self.sidebar_indent(),
            copy_on_selection: self.copy_on_selection(),
        }
    }

    /// 되살리기 설정. `never`만 끄고, 키가 없거나 알 수 없는 값이거나 주석 처리된 값은 `always`다.
    ///
    /// Examples
    /// --------
    /// | 설정 파일 내용                                      | 결과     |
    /// |-----------------------------------------------------|----------|
    /// | `{ "paddock.terminal.restoreOnRestart": "never" }`  | `Never`  |
    /// | `{ "paddock.terminal.restoreOnRestart": "x" }` · `{}` · 빈 내용 | `Always` |
    /// | `// "paddock.terminal.restoreOnRestart": "never"`   | `Always` |
    pub fn restore_on_restart(&self) -> RestoreOnRestart {
        match self.get(key::RESTORE_ON_RESTART).and_then(Value::as_str) {
            Some("never") => RestoreOnRestart::Never,
            _ => RestoreOnRestart::Always,
        }
    }

    /// 폰 원격 접속을 켤지. 기본은 끔(false)이다.
    pub fn remote_enabled(&self) -> bool {
        self.get(key::REMOTE_ENABLED).and_then(Value::as_bool).unwrap_or(false)
    }

    /// `tailscale serve` HTTPS 포트. 없거나 1..=65535 밖이면 기본 8443이다.
    pub fn remote_https_port(&self) -> u16 {
        self.get(key::REMOTE_HTTPS_PORT)
            .and_then(Value::as_u64)
            .and_then(|n| u16::try_from(n).ok())
            .filter(|port| *port > 0)
            .unwrap_or(limit::REMOTE_HTTPS_PORT_DEFAULT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Mode;

    #[test]
    fn test_c_d23_jsonc_comments_and_trailing_commas_are_accepted_but_urls_survive() {
        let text = "{\n  // zoom\n  \"window.zoomLevel\": 3, /* big */\n  \"u\": \"http://x//y,}\",\n}";
        let values = SettingValues::from_texts(text, "");
        assert_eq!(values.get("window.zoomLevel").and_then(Value::as_f64), Some(3.0));
        assert_eq!(values.get("u").and_then(Value::as_str), Some("http://x//y,}"));
    }

    #[test]
    fn test_c_d23_native_value_wins_over_the_old_apps_and_broken_files_read_as_empty() {
        let values = SettingValues::from_texts(r#"{"a": 1}"#, r#"{"a": 2, "b": 3}"#);
        assert_eq!(values.get("a").and_then(Value::as_i64), Some(1));
        assert_eq!(values.get("b").and_then(Value::as_i64), Some(3), "the old value is the default");
        let neither = SettingValues::from_texts("{oops", "[1]");
        assert_eq!(neither.get("a"), None);
    }

    #[test]
    fn test_c_restore_pref_only_never_turns_restoring_off() {
        let read = |text: &str| SettingValues::from_texts(text, "").restore_on_restart();
        assert_eq!(read(r#"{ "paddock.terminal.restoreOnRestart": "never" }"#), RestoreOnRestart::Never);
        assert_eq!(read(r#"{ "paddock.terminal.restoreOnRestart": "always" }"#), RestoreOnRestart::Always);
        assert_eq!(read(r#"{ "paddock.terminal.restoreOnRestart": "x" }"#), RestoreOnRestart::Always);
        assert_eq!(read("{}"), RestoreOnRestart::Always);
        assert_eq!(read(""), RestoreOnRestart::Always);
        assert_eq!(read("{\n // \"paddock.terminal.restoreOnRestart\": \"never\"\n}"), RestoreOnRestart::Always);
    }

    #[test]
    fn test_c_restore_pref_native_file_wins_and_the_old_apps_never_is_the_default() {
        let never = r#"{ "paddock.terminal.restoreOnRestart": "never" }"#;
        let always = r#"{ "paddock.terminal.restoreOnRestart": "always" }"#;
        assert_eq!(SettingValues::from_texts("", never).restore_on_restart(), RestoreOnRestart::Never);
        assert_eq!(SettingValues::from_texts(always, never).restore_on_restart(), RestoreOnRestart::Always);
        assert_eq!(SettingValues::from_texts(never, always).restore_on_restart(), RestoreOnRestart::Never);
    }
    #[test]
    fn test_c_d79_the_memory_notice_limit_steps_by_512_inside_zero_and_65536() {
        assert_eq!(step_memory_notice_mb(4096, 1), 4608);
        assert_eq!(step_memory_notice_mb(4096, -1), 3584);
        assert_eq!(step_memory_notice_mb(0, -1), 0);
        assert_eq!(step_memory_notice_mb(65536, 1), 65536);
        assert_eq!(step_memory_notice_mb(300, -1), 0);
    }

    #[test]
    fn test_the_next_waiting_shortcut_falls_back_to_ctrl_tab_unless_the_value_is_an_acceptable_key() {
        let read = |text: &str| SettingValues::from_texts(text, "").next_waiting_shortcut().to_setting();
        assert_eq!(read(""), "ctrl+tab");
        assert_eq!(read(r#"{"paddock.shortcuts.nextWaiting": "F8"}"#), "f8");
        for value in ["3", r#""j""#, r#""ctrl+c""#, r#""x+y""#] {
            assert_eq!(read(&format!(r#"{{"paddock.shortcuts.nextWaiting": {value}}}"#)), "ctrl+tab", "{value}");
        }
    }

    #[test]
    fn test_the_agent_status_hook_setting_defaults_to_on_unless_it_is_false() {
        let read = |text: &str| SettingValues::from_texts(text, "");
        assert!(read("").agent_status_hook());
        assert!(!read(r#"{"paddock.agents.statusHook": false}"#).agent_status_hook());
        assert!(read(r#"{"paddock.agents.statusHook": true}"#).agent_status_hook());
        assert!(read(r#"{"paddock.agents.statusHook": "no"}"#).agent_status_hook());
    }

    #[test]
    fn test_c_d79_the_memory_notice_settings_default_to_off_4096_and_ask() {
        let read = |native: &str| SettingValues::from_texts(native, "");
        assert!(!read("").memory_notice());
        assert!(read(r#"{"paddock.agents.memoryNotice": true}"#).memory_notice());
        assert!(!read(r#"{"paddock.agents.memoryNotice": "yes"}"#).memory_notice());
        assert_eq!(read("").memory_notice_minimum_mb(), 4096);
        assert_eq!(read(r#"{"paddock.agents.memoryNoticeMinimumMb": 2048}"#).memory_notice_minimum_mb(), 2048);
        assert_eq!(read(r#"{"paddock.agents.memoryNoticeMinimumMb": 1.9}"#).memory_notice_minimum_mb(), 1);
        assert_eq!(read(r#"{"paddock.agents.memoryNoticeMinimumMb": -5}"#).memory_notice_minimum_mb(), 4096);
        assert_eq!(read(r#"{"paddock.agents.memoryNoticeMinimumMb": "x"}"#).memory_notice_minimum_mb(), 4096);
        assert_eq!(read(r#"{"paddock.agents.memoryNoticeMinimumMb": 0}"#).memory_notice_minimum_mb(), 0);
        assert_eq!(read("").wsl_claude_launcher(), WslClaudeLauncherSetting::Ask);
        assert_eq!(read(r#"{"paddock.wsl.claudeLauncher": "on"}"#).wsl_claude_launcher(), WslClaudeLauncherSetting::On);
        assert_eq!(
            read(r#"{"paddock.wsl.claudeLauncher": "off"}"#).wsl_claude_launcher(),
            WslClaudeLauncherSetting::Off
        );
        assert_eq!(
            read(r#"{"paddock.wsl.claudeLauncher": "maybe"}"#).wsl_claude_launcher(),
            WslClaudeLauncherSetting::Ask
        );
    }

    #[test]
    fn test_c_d79_status_bar_items_are_on_unless_a_setting_turns_one_off() {
        let read = |native: &str, legacy: &str, item: &str| SettingValues::from_texts(native, legacy).status_item(item);
        assert!(read("", "", key::STATUS_BAR_CLAUDE));
        assert!(!read("", r#"{"paddock.statusBar.codex": false}"#, key::STATUS_BAR_CODEX));
        assert!(read(
            r#"{"paddock.statusBar.codex": true}"#,
            r#"{"paddock.statusBar.codex": false}"#,
            key::STATUS_BAR_CODEX
        ));
        assert!(read(r#"{"paddock.statusBar.memory": "no"}"#, "", key::STATUS_BAR_MEMORY));
        assert!(
            read("", r#"{"paddock.statusBar.claude": false}"#, key::STATUS_BAR_MEMORY),
            "one item does not turn off another"
        );
    }

    #[test]
    fn test_try_parse_settings_tells_broken_files_from_empty_ones() {
        assert_eq!(try_parse_settings("  \n"), Some(Map::new()));
        assert_eq!(
            try_parse_settings("{ \"a\": 1, // note\n}").and_then(|map| map.get("a").cloned()),
            Some(Value::from(1))
        );
        assert_eq!(try_parse_settings("{ \"a\": 1, oops"), None);
        assert_eq!(try_parse_settings("[1]"), None);
    }

    #[test]
    fn test_c_d41_default_shell_profile_name_maps_to_shell_name() {
        // 기존 앱 번들 설정의 Windows 프로필 id 그대로: `WSL`은 기본 배포판, `WSL:<배포판>`은 그 밖의 배포판.
        let shell = |name: &str| shell_of_profile(name).map(|found| (found.shell, found.wsl_distribution));
        assert_eq!(shell("PowerShell"), Some(("powershell", None)));
        assert_eq!(shell("Command Prompt"), Some(("cmd", None)));
        assert_eq!(shell("Git Bash"), Some(("gitbash", None)));
        assert_eq!(shell("WSL"), Some(("wsl", None)));
        assert_eq!(shell("WSL:Ubuntu-24.04"), Some(("wsl", Some("Ubuntu-24.04".to_string()))));
        assert_eq!(shell("bash"), Some(("bash", None)));
        assert_eq!(shell("SHELL"), Some(("bash", None)));
    }

    #[test]
    fn test_c_d41_unknown_default_shell_profile_falls_back_to_default() {
        for name in ["", "  ", "fish", "My Custom Shell", "WSL:", "WSL: ", "Ubuntu (WSL)", "powershell"] {
            assert_eq!(shell_of_profile(name), None, "{name:?}");
        }
    }

    #[test]
    fn test_c_d47_profile_name_written_for_a_shell_reads_back_as_the_same_shell() {
        // 기본 배포판은 `WSL`로 쓰고 읽으면 배포판 미지정(기본 배포판)이다. 그 밖의 배포판은 `WSL:<배포판>`이다.
        let written = |shell: &str, distribution: Option<&str>| profile_of_shell(shell, distribution, Some("Ubuntu"));
        assert_eq!(written("powershell", None), "PowerShell");
        assert_eq!(written("cmd", None), "Command Prompt");
        assert_eq!(written("gitbash", None), "Git Bash");
        assert_eq!(written("bash", None), "bash");
        assert_eq!(written("wsl", Some("Ubuntu")), "WSL");
        assert_eq!(written("wsl", Some("Debian")), "WSL:Debian");
        assert_eq!(written("wsl", None), "WSL");
        for (shell, distribution) in [("powershell", None), ("cmd", None), ("gitbash", None), ("bash", None)] {
            let found = shell_of_profile(&written(shell, distribution)).expect(shell);
            assert_eq!((found.shell, found.wsl_distribution.as_deref()), (shell, distribution));
        }
        let debian = shell_of_profile(&written("wsl", Some("Debian"))).expect("WSL:Debian");
        assert_eq!((debian.shell, debian.wsl_distribution.as_deref()), ("wsl", Some("Debian")));
        let default = shell_of_profile(&written("wsl", Some("Ubuntu"))).expect("WSL");
        assert_eq!((default.shell, default.wsl_distribution), ("wsl", None));
    }

    #[test]
    fn test_c_d41_old_apps_sound_off_is_read_when_native_has_no_value() {
        assert!(SettingValues::from_texts("", "").agent_done_sound());
        assert!(!SettingValues::from_texts("", r#"{"paddock.agentDoneSound": false}"#).agent_done_sound());
        let native_on = r#"{"paddock.agentDoneSound": true}"#;
        assert!(SettingValues::from_texts(native_on, r#"{"paddock.agentDoneSound": false}"#).agent_done_sound());
        assert!(SettingValues::from_texts(r#"{"paddock.agentDoneSound": "no"}"#, "").agent_done_sound());
    }

    #[test]
    fn test_c_d41_appearance_follows_the_old_apps_values_until_native_has_its_own() {
        let old = r#"{
            "window.zoomLevel": 3, "workbench.colorTheme": "Mermaid Light", "terminal.integrated.fontSize": 18,
            "terminal.integrated.fontFamily": "'Cascadia Mono', 'Malgun Gothic', monospace",
            "paddock.interfaceFontFamily": "Inter"
        }"#;
        let appearance = SettingValues::from_texts("", old).appearance();
        assert_eq!(appearance.mode, Mode::Light);
        assert_eq!(appearance.zoom_level, 3.0);
        assert_eq!(appearance.terminal_font_size, 18);
        assert_eq!(appearance.terminal_font_family.as_deref(), Some("Cascadia Mono"));
        assert_eq!(appearance.interface_font_family.as_deref(), Some("Inter"));
        let native = SettingValues::from_texts(r#"{"workbench.colorTheme": "Mermaid Dark"}"#, old).appearance();
        assert_eq!((native.mode, native.zoom_level), (Mode::Dark, 3.0));
        let none = SettingValues::from_texts("", "").appearance();
        assert_eq!((none.mode, none.zoom_level, none.terminal_font_size), (Mode::Dark, 0.0, 14));
        assert_eq!((none.terminal_font_family, none.interface_font_family), (None, None));
    }

    #[test]
    fn test_c_d41_terminal_font_size_is_kept_inside_the_range_and_bad_values_read_as_default() {
        let size = |text: &str| SettingValues::from_texts(text, "").terminal_font_size();
        assert_eq!(size(r#"{"terminal.integrated.fontSize": 99}"#), 24);
        assert_eq!(size(r#"{"terminal.integrated.fontSize": 3}"#), 10);
        assert_eq!(size(r#"{"terminal.integrated.fontSize": 16.4}"#), 16);
        assert_eq!(size(r#"{"terminal.integrated.fontSize": "big"}"#), 14);
    }

    #[test]
    fn test_c_d41_font_family_setting_uses_the_first_named_family_and_skips_generic_names() {
        let first = |value: &str| first_font_family(value);
        assert_eq!(first("'Consolas', 'Malgun Gothic', monospace").as_deref(), Some("Consolas"));
        assert_eq!(first("\"Fira Code\", monospace").as_deref(), Some("Fira Code"));
        assert_eq!(first("DejaVu Sans Mono, monospace").as_deref(), Some("DejaVu Sans Mono"));
        assert_eq!(first("monospace"), None);
        assert_eq!(first("  "), None);
        let written = terminal_font_setting("JetBrains Mono");
        assert!(written.starts_with("'JetBrains Mono', "), "{written}");
        assert!(written.contains("'Malgun Gothic'"), "{written}");
        assert_eq!(first(&written).as_deref(), Some("JetBrains Mono"));
    }

    #[test]
    fn test_c_d41_quick_setting_steps_stop_at_the_limits() {
        assert_eq!(step_font_size(14, 1), 15);
        assert_eq!(step_font_size(limit::FONT_SIZE_MAX, 1), limit::FONT_SIZE_MAX);
        assert_eq!(step_font_size(limit::FONT_SIZE_MIN, -1), limit::FONT_SIZE_MIN);
        assert_eq!(step_zoom_level(0.0, 1), 1.0);
        assert_eq!(step_zoom_level(2.6, 1), 4.0, "a fractional level rounds first");
        assert_eq!(step_zoom_level(limit::ZOOM_MAX, 1), limit::ZOOM_MAX);
        assert_eq!(step_zoom_level(limit::ZOOM_MIN, -1), limit::ZOOM_MIN);
    }

    #[test]
    fn test_c_sync_6_sidebar_indent_defaults_to_12_and_is_kept_inside_6_to_24() {
        let indent = |text: &str| SettingValues::from_texts(text, "").sidebar_indent();
        assert_eq!(indent(""), 12);
        assert_eq!(indent(r#"{"paddock.sidebarIndent": 20}"#), 20);
        assert_eq!(indent(r#"{"paddock.sidebarIndent": 3}"#), 6);
        assert_eq!(indent(r#"{"paddock.sidebarIndent": 99}"#), 24);
        assert_eq!(indent(r#"{"paddock.sidebarIndent": 0}"#), 12);
        assert_eq!(indent(r#"{"paddock.sidebarIndent": "wide"}"#), 12);
        // 기존 앱 설정 파일의 값이 기본값이고 네이티브 값이 먼저다.
        let old = r#"{"paddock.sidebarIndent": 16}"#;
        assert_eq!(SettingValues::from_texts("", old).appearance().sidebar_indent, 16);
        assert_eq!(SettingValues::from_texts(r#"{"paddock.sidebarIndent": 8}"#, old).sidebar_indent(), 8);
        assert_eq!(step_sidebar_indent(12, 1), 13);
        assert_eq!(step_sidebar_indent(limit::SIDEBAR_INDENT_MAX, 1), limit::SIDEBAR_INDENT_MAX);
        assert_eq!(step_sidebar_indent(limit::SIDEBAR_INDENT_MIN, -1), limit::SIDEBAR_INDENT_MIN);
    }

    #[test]
    fn test_auto_save_is_on_unless_the_setting_is_off_and_the_delay_is_clamped() {
        let values = |text: &str| SettingValues::from_texts(text, "");
        assert!(values("").auto_save());
        assert!(values(r#"{"files.autoSave": "afterDelay"}"#).auto_save());
        assert!(values(r#"{"files.autoSave": "onFocusChange"}"#).auto_save());
        assert!(!values(r#"{"files.autoSave": "off"}"#).auto_save());
        assert!(values(r#"{"files.autoSave": false}"#).auto_save());
        // 네이티브 값이 기존 앱의 값보다 먼저다.
        assert!(
            SettingValues::from_texts(r#"{"files.autoSave": "afterDelay"}"#, r#"{"files.autoSave": "off"}"#)
                .auto_save()
        );
        assert_eq!(values("").auto_save_delay_ms(), 1000);
        assert_eq!(values(r#"{"files.autoSaveDelay": 2500}"#).auto_save_delay_ms(), 2500);
        assert_eq!(values(r#"{"files.autoSaveDelay": 5}"#).auto_save_delay_ms(), 100);
        assert_eq!(values(r#"{"files.autoSaveDelay": 999999}"#).auto_save_delay_ms(), 60_000);
        assert_eq!(values(r#"{"files.autoSaveDelay": -3}"#).auto_save_delay_ms(), 100);
        assert_eq!(values(r#"{"files.autoSaveDelay": "x"}"#).auto_save_delay_ms(), 1000);
    }

    #[test]
    fn test_word_wrap_is_on_unless_the_setting_is_off() {
        let wrap = |text: &str| SettingValues::from_texts(text, "").word_wrap();
        assert!(wrap(""));
        assert!(wrap(r#"{"editor.wordWrap": "on"}"#));
        assert!(wrap(r#"{"editor.wordWrap": "bounded"}"#));
        assert!(!wrap(r#"{"editor.wordWrap": "off"}"#));
        assert!(!wrap(r#"{"editor.wordWrap": false}"#));
        assert!(wrap(r#"{"editor.wordWrap": 3}"#));
    }

    #[test]
    fn test_c_sync_7_copy_on_selection_is_on_unless_the_setting_is_a_false_boolean() {
        let on = |text: &str| SettingValues::from_texts(text, "").copy_on_selection();
        assert!(on(""));
        assert!(!on(r#"{"terminal.integrated.copyOnSelection": false}"#));
        assert!(on(r#"{"terminal.integrated.copyOnSelection": "no"}"#));
        assert!(
            !SettingValues::from_texts("", r#"{"terminal.integrated.copyOnSelection": false}"#)
                .appearance()
                .copy_on_selection
        );
    }

    #[test]
    fn test_remote_settings_default_to_off_and_port_8443() {
        let empty = SettingValues::from_texts("", "");
        assert!(!empty.remote_enabled());
        assert_eq!(empty.remote_https_port(), 8443);

        let configured =
            SettingValues::from_texts(r#"{"paddock.remote.enabled": true, "paddock.remote.httpsPort": 9443}"#, "");
        assert!(configured.remote_enabled());
        assert_eq!(configured.remote_https_port(), 9443);

        let zero_port = SettingValues::from_texts(r#"{"paddock.remote.httpsPort": 0}"#, "");
        assert_eq!(zero_port.remote_https_port(), 8443);
    }
}
