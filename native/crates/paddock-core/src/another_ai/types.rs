//! 의견을 묻는 글의 질문 종류.
/// 답 검사의 종류. 글 만들기·답 읽기·터미널에 붙이는 글이 모두 이 값에서 갈린다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckKind {
    /// 깨 볼 답의 틀린 곳을 찾는다. 답은 `ISSUES`·`VERDICT` 틀로 읽는다.
    FindMistakes,
    /// 사용자가 쓴 질문에 답하게 한다. 답은 해석하지 않고 전문을 그대로 보인다.
    FreeQuestion {
        /// 앞뒤 공백을 뺀 질문. 기본 질문과 다르고 비어 있지 않다.
        question: String,
    },
}

impl CheckKind {
    /// 시작 창의 질문 칸을 채우는 기본 질문. 이 글 그대로(또는 빈 칸)면 틀린 곳 찾기다.
    pub const DEFAULT_QUESTION: &'static str = "Is this answer right? Find what is wrong or missing.";

    /// 질문 칸의 글로 종류를 정한다. 이 판정은 여기서만 한다.
    ///
    /// Examples
    /// --------
    /// | 질문 칸 | 결과 |
    /// |---|---|
    /// | (빈 글)·공백뿐 | `FindMistakes` |
    /// | 기본 질문 그대로(앞뒤 공백 무시) | `FindMistakes` |
    /// | 기본 질문을 고침 | `FreeQuestion`(앞뒤 공백을 뺀 글) |
    pub fn of_question(question: &str) -> Self {
        let question = question.trim();
        if question.is_empty() || question == Self::DEFAULT_QUESTION {
            Self::FindMistakes
        } else {
            Self::FreeQuestion { question: question.to_string() }
        }
    }

    /// 자유 질문의 질문 글. 틀린 곳 찾기면 None이다.
    pub fn question(&self) -> Option<&str> {
        match self {
            Self::FindMistakes => None,
            Self::FreeQuestion { question } => Some(question),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_box_decides_the_kind_in_one_place() {
        let free = |question: &str| CheckKind::FreeQuestion { question: question.to_string() };
        let table = [
            ("", CheckKind::FindMistakes),
            (" \n\t ", CheckKind::FindMistakes),
            (CheckKind::DEFAULT_QUESTION, CheckKind::FindMistakes),
            ("\n  Is this answer right? Find what is wrong or missing. \n", CheckKind::FindMistakes),
            ("Is there a simpler way?", free("Is there a simpler way?")),
            ("  Is there a simpler way?\n", free("Is there a simpler way?")),
            // 기본 질문과 한 글자라도 다르면 자유 질문이다.
            ("Is this answer right?", free("Is this answer right?")),
            (
                "is this answer right? Find what is wrong or missing.",
                free("is this answer right? Find what is wrong or missing."),
            ),
            (
                &format!("{} Also the tests.", CheckKind::DEFAULT_QUESTION),
                free(&format!("{} Also the tests.", CheckKind::DEFAULT_QUESTION)),
            ),
        ];
        for (text, expected) in table {
            assert_eq!(CheckKind::of_question(text), expected, "{text:?}");
        }
        assert_eq!(CheckKind::FindMistakes.question(), None);
        assert_eq!(free("q").question(), Some("q"));
    }
}
