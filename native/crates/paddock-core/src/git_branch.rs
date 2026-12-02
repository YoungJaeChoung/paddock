//! 가지(branch) 이름 규칙: 새 가지 이름 다듬기·검사, `for-each-ref` 출력 읽기, 가지 메뉴에 보일 개수.
//!
//! 검사는 `git check-ref-format --branch`와 같은 규칙이다. 앱이 git을 부르기 전에 이유를 바로 보여 주려고 여기서 따로 판정한다.

/// 가지 메뉴에 보일 가지 수의 상한. 메뉴 판에는 스크롤이 없어 최근 커밋 순으로 이만큼만 보인다.
pub const MENU_LIMIT: usize = 20;

/// 새 가지 이름 검사 결과.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchNameCheck {
    /// 아직 아무것도 적지 않았다. 이유는 보이지 않고 OK만 꺼진다.
    Empty,
    Valid,
    /// 쓸 수 없는 이름. 값은 입력칸 아래에 보일 이유다.
    Invalid(&'static str),
}

/// 입력한 이름을 가지 이름 꼴로 다듬는다: 앞뒤 공백을 떼고, 안쪽의 공백 덩어리는 `-` 하나로 바꾼다.
///
/// Examples
/// --------
/// | 입력              | 결과            |
/// |-------------------|-----------------|
/// | `  fix login  `   | `fix-login`     |
/// | `a  b\tc`        | `a-b-c`         |
/// | `feature/x`       | `feature/x`     |
pub fn normalize_branch_name(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join("-")
}

/// 가지 이름 하나를 `git check-ref-format --branch` 규칙으로 검사한다. 이미 있는 가지와 겹치는지는 `new_branch_check`가 본다.
///
/// Examples
/// --------
/// | 이름            | 결과                                   |
/// |-----------------|----------------------------------------|
/// | `feature/x`     | `Valid`                                |
/// | `-x`            | 앞의 `-` 이유                          |
/// | `a..b`          | 금지 글자 이유                         |
/// | `a/.b`          | 마디 앞의 `.` 이유                     |
/// | `a.lock`        | 끝 이유                                |
/// | `HEAD`          | 예약 이름 이유                         |
pub fn branch_name_check(name: &str) -> BranchNameCheck {
    let has_bad_char =
        name.chars().any(|ch| ch.is_ascii_control() || matches!(ch, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\'));
    let parts: Vec<&str> = name.split('/').collect();
    if name.is_empty() {
        BranchNameCheck::Empty
    } else if name == "HEAD" || name == "@" {
        BranchNameCheck::Invalid("This name is reserved by Git.")
    } else if name.starts_with('-') {
        BranchNameCheck::Invalid("A branch name can't start with '-'.")
    } else if has_bad_char || name.contains("..") || name.contains("@{") {
        BranchNameCheck::Invalid("A branch name can't contain spaces, '..', '@{', '\\' or any of ~ ^ : ? * [")
    } else if parts.iter().any(|part| part.is_empty()) {
        BranchNameCheck::Invalid("A branch name can't start or end with '/' or contain '//'.")
    } else if parts.iter().any(|part| part.starts_with('.')) {
        BranchNameCheck::Invalid("No part of a branch name can start with '.'.")
    } else if name.ends_with('.') || parts.iter().any(|part| part.ends_with(".lock")) {
        BranchNameCheck::Invalid("A branch name can't end with '.' or '.lock'.")
    } else {
        BranchNameCheck::Valid
    }
}

/// 새 가지 이름 검사: 규칙 검사에 더해 이미 있는 가지(`existing`)와 같은 이름이면 쓸 수 없다.
pub fn new_branch_check(
    name: &str,
    existing: &[String],
) -> BranchNameCheck {
    match branch_name_check(name) {
        BranchNameCheck::Valid if existing.iter().any(|branch| branch == name) => {
            BranchNameCheck::Invalid("A branch with this name already exists.")
        }
        check => check,
    }
}

/// 가지 메뉴에 올릴 가지 이름: `-`로 시작하는 이름은 뺀다. 그런 가지는 `git branch`로는 만들 수 없지만 `git update-ref`로는 생기고,
/// 전환 인자에서 옵션으로 읽힐 위험이 있어(git 2.24 미만은 `--end-of-options`를 모른다) 메뉴에 내놓지 않는다.
pub fn switchable_branches(names: Vec<String>) -> Vec<String> {
    names.into_iter().filter(|name| !name.starts_with('-')).collect()
}

/// 한 줄에 하나씩 나온 이름 목록(`for-each-ref`·`git remote` 출력)을 읽는다. 빈 줄은 건너뛴다.
pub fn parse_lines(text: &str) -> Vec<String> {
    text.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_string).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_typed_names_are_trimmed_and_inner_spaces_become_dashes() {
        assert_eq!(normalize_branch_name("  fix login  "), "fix-login");
        assert_eq!(normalize_branch_name("a  b\tc"), "a-b-c");
        assert_eq!(normalize_branch_name("feature/새 일"), "feature/새-일");
        assert_eq!(normalize_branch_name("   "), "");
    }

    #[test]
    fn test_branch_names_follow_check_ref_format() {
        for valid in ["main", "feature/x", "fix-1.2", "새가지", "a@b", "v1.0/rc"] {
            assert_eq!(branch_name_check(valid), BranchNameCheck::Valid, "{valid}");
        }
        assert_eq!(branch_name_check(""), BranchNameCheck::Empty);
        for invalid in [
            "-x", "HEAD", "@", "a..b", "a b", "a~1", "a^", "a:b", "a?", "a*", "a[", "a\\b", "a@{1}", "a\u{7}", "/a",
            "a/", "a//b", ".a", "a/.b", "a.", "a.lock", "a.lock/b",
        ] {
            assert!(matches!(branch_name_check(invalid), BranchNameCheck::Invalid(_)), "{invalid:?}");
        }
    }

    #[test]
    fn test_a_new_branch_cannot_reuse_an_existing_name() {
        let existing = vec!["main".to_string(), "dev".to_string()];
        assert!(
            matches!(new_branch_check("dev", &existing), BranchNameCheck::Invalid(reason) if reason.contains("exists"))
        );
        assert_eq!(new_branch_check("dev2", &existing), BranchNameCheck::Valid);
        assert_eq!(new_branch_check("", &existing), BranchNameCheck::Empty);
    }

    #[test]
    fn test_dashed_branch_names_never_reach_the_menu() {
        let names = vec!["main".to_string(), "-f".to_string(), "dev".to_string()];
        assert_eq!(switchable_branches(names), ["main", "dev"]);
    }

    #[test]
    fn test_name_lists_skip_blank_lines() {
        assert_eq!(parse_lines("main\n  dev \n\nfeature/x\n"), ["main", "dev", "feature/x"]);
        assert!(parse_lines("").is_empty());
    }
}
