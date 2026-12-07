//! 계정을 지원하는 CLI 도구(공급자)의 정체 표: 이름·표시 글자·계정 폴더를 알리는 방식·기본 폴더.
//!
//! 도구 이름으로 갈라지는 분기 중 "이 도구가 무엇인가"를 묻는 것은 이 표에서 찾고, 도구마다 다르게 동작하는 일(Claude의 설정 파일, Codex의 사용량 조회 등)은 각 모듈에서 도구 이름을 적은 분기로 둔다.

/// 도구에 계정 폴더를 알리는 방식.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderBy {
    /// 환경 변수 이름(`CLAUDE_CONFIG_DIR`·`CODEX_HOME`).
    Environment(&'static str),
    /// 실행 인자 이름(`--gemini_dir`). 값은 `이름=값` 한 단어로 붙인다.
    Argument(&'static str),
}

/// 계정을 지원하는 도구 하나.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Provider {
    /// 저장·비교에 쓰는 이름(`claude`).
    pub id: &'static str,
    /// 화면에 보이는 이름(`Claude`).
    pub title: &'static str,
    /// 계정 폴더를 도구에 알리는 방식.
    pub folder_by: FolderBy,
    /// 계정 버튼 없이 친 "기본 CLI"의 폴더(홈 기준 상대 경로).
    pub default_folder: &'static str,
}

/// 지원하는 도구 표.
pub struct Providers;

impl Providers {
    pub const ALL: [Provider; 3] = [
        Provider {
            id: "claude",
            title: "Claude",
            folder_by: FolderBy::Environment("CLAUDE_CONFIG_DIR"),
            default_folder: ".claude",
        },
        Provider {
            id: "codex",
            title: "Codex",
            folder_by: FolderBy::Environment("CODEX_HOME"),
            default_folder: ".codex",
        },
        Provider {
            id: "agy",
            title: "Antigravity",
            folder_by: FolderBy::Argument("--gemini_dir"),
            default_folder: ".gemini",
        },
    ];

    /// `ALL`의 이름들(화면의 도구 고르기 순서).
    pub const IDS: [&'static str; 3] = ["claude", "codex", "agy"];

    /// 이름으로 도구를 찾는다. 모르는 이름이면 None이다.
    ///
    /// Examples
    /// --------
    /// | id      | 결과                |
    /// |---------|---------------------|
    /// | `codex` | `Codex` 줄          |
    /// | `bash`  | None                |
    pub fn find(id: &str) -> Option<&'static Provider> {
        Self::ALL.iter().find(|provider| provider.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_provider_ids_are_unique_and_match_the_table() {
        for (index, provider) in Providers::ALL.iter().enumerate() {
            assert_eq!(Providers::IDS[index], provider.id);
            assert_eq!(Providers::ALL.iter().filter(|other| other.id == provider.id).count(), 1);
        }
        assert_eq!(Providers::IDS.len(), Providers::ALL.len());
    }

    #[test]
    fn test_find_returns_none_for_an_unknown_provider() {
        assert_eq!(Providers::find("x"), None);
        assert_eq!(Providers::find("codex").map(|provider| provider.title), Some("Codex"));
    }
}
