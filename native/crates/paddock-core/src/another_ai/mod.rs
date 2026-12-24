//! 다른 AI에게 의견을 묻거나 일을 넘길 때의 순수 로직: 대화 기록에서 차례 뽑기, 터미널로 옮기는 글 셋, 보낼 터미널·붙일 때 판정, 고르기 기억.
//!
//! 프로세스·시간·화면을 모른다. 터미널과 화면을 다루는 쪽은 `paddock-app`의 `another_ai`다.
//!
//! 대화 본문(질문·답·기록 파일의 글)은 사용자가 보내는 동안 메모리에만 두고, 디스크와 로그에 남기지 않는다.

pub mod agy_transcript;
pub mod agy_turns;
pub mod answer_text;
pub mod codex_turns;
pub mod fork;
pub mod mcp_bridge;
pub mod placement;
pub mod prompt;
pub mod rules;
pub mod share_picks;
pub mod transcript;
pub mod turns;
pub mod types;
pub mod views;
pub mod watchdog;
