//! 터미널로 옮기는 글의 규칙 값. 값을 바꿀 일이 생기면 이 파일만 고친다.

/// 함께 넘기는 자료의 크기.
pub struct ShareRules;

impl ShareRules {
    /// 함께 넘기는 최근 대화 건수.
    pub const N_RECENT_MESSAGES: usize = 6;
    /// 넘기는 최근 대화 한 건의 글자 수 상한.
    pub const N_CHARS_MESSAGE: usize = 2_000;
    pub const N_CHARS_DIFF: usize = 20_000;
}

/// 일 넘기기가 함께 넘기는 최근 대화의 규칙 값. 앞선 글의 글자 수 상한은 `ShareRules::N_CHARS_MESSAGE`이고,
/// 가장 최근 글(직전 AI 답 등)은 잘리지 않도록 더 넉넉한 상한을 쓴다.
pub struct HandoverRules;

impl HandoverRules {
    /// 마지막 글부터 거꾸로 센 건수 상한.
    pub const N_MESSAGES: usize = 30;
    /// 가장 최근 글 한 건의 글자 수 상한.
    pub const N_CHARS_LAST_MESSAGE: usize = 8_000;
    /// 전체 글자 수 상한. 넘으면 오래된 건부터 뺀다.
    pub const N_CHARS_TOTAL: usize = 40_000;
}

/// 의견을 묻고 돌려받는 글의 규칙 값.
pub struct CheckRules;

impl CheckRules {
    /// 돌려보내는 글이 알려 주는 검토 길이(질문을 고치지 않았을 때).
    pub const N_WORDS_CRITIQUE: usize = 400;
    /// 돌려보내는 글이 알려 주는 답 길이(질문을 고쳐 썼을 때).
    pub const N_WORDS_QUESTION: usize = 500;
    /// 대상에게 넘기는 답의 글자 수 상한.
    pub const N_CHARS_ANSWER: usize = 12_000;
    /// 함께 넘기는 앞 대화(마지막 질문과 답 앞의 말)의 건수 상한.
    pub const N_MESSAGES_EARLIER: usize = 10;
    /// 앞 대화 한 건의 글자 수 상한.
    pub const N_CHARS_EARLIER_MESSAGE: usize = 2_000;
    /// 앞 대화 전체의 글자 수 상한. 넘으면 오래된 건부터 뺀다.
    pub const N_CHARS_EARLIER_TOTAL: usize = 16_000;
    /// 돌려보내는 글에 넣는 더 물은 대화 전체의 글자 수 상한. 넘으면 오래된 건부터 뺀다(새 것이 남는다).
    pub const N_CHARS_FOLLOW_UP_TOTAL: usize = 16_000;
}
