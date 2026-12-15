//! 결론을 터미널 입력 줄에 붙일 글로 다듬기.

/// 모델이 쓴 결론에서 터미널이 명령으로 받아들일 글자를 없앤다.
///
/// 결론은 입력 줄에 놓이기만 하고 실행은 사용자가 Enter로 한다. 붙여넣기 감싸기가 꺼진 터미널에서는 줄바꿈이
/// Enter로 가므로 한 줄로 만들고, 감싸기가 켜져 있어도 제어 문자(ESC 등)로 감싸기를 빠져나가지 못하게 지운다.
/// 빈 글이거나 제어 문자뿐이면 빈 글을 돌려준다.
///
/// Examples
/// --------
/// | answer | is_paste_wrapped | 결과 |
/// |---|---|---|
/// | `"a\r\nb\n"` | true | `"a\nb"` |
/// | `"a\n\n  b"` | false | `"a b"` |
/// | `"a\tb"` | true | `"a\tb"` |
/// | `"a\tb"` | false | `"a b"` (탭은 입력 줄의 자동 완성을 부른다) |
/// | `"x\u{1b}[201~y"` | true | `"x[201~y"` |
pub fn paste_safe(
    answer: &str,
    is_paste_wrapped: bool,
) -> String {
    let cleaned: String = answer
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|character| matches!(character, '\n' | '\t') || !character.is_control())
        .collect();
    if is_paste_wrapped {
        cleaned.trim().to_string()
    } else {
        let lines: Vec<String> = cleaned
            .lines()
            .map(|line| line.replace('\t', " ").trim().to_string())
            .filter(|line| !line.is_empty())
            .collect();
        lines.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::paste_safe;

    #[test]
    fn paste_safe_table() {
        let cases = [
            ("a\r\nb\n", true, "a\nb"),
            ("a\n\n  b", false, "a b"),
            ("a\rb", false, "a b"),
            ("a\tb", true, "a\tb"),
            ("a\tb", false, "a b"),
            ("x\u{1b}[201~\ny", true, "x[201~\ny"),
            ("x\u{1b}[201~\ny", false, "x[201~ y"),
            ("x\u{9b}201~\u{7}\u{0}\u{7f}y", true, "x201~y"),
            ("한글\n답", false, "한글 답"),
            ("\u{1b}", false, ""),
        ];
        for (answer, is_paste_wrapped, expected) in cases {
            assert_eq!(paste_safe(answer, is_paste_wrapped), expected, "{answer:?} {is_paste_wrapped}");
        }
    }
}
