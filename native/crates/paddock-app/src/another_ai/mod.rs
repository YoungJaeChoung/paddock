//! 다른 AI에게 의견을 묻거나 일을 넘기기: 창, 보낼 글을 들고 있다 놓기, 답을 돌려보내는 연결, 고르기 기억.
//!
//! 규칙·글 만들기·판정은 `paddock_core::another_ai`에 있다. 이 모듈은 파일·터미널·화면만 맡는다.
//! 창의 상태와 규칙(`dialog_model`·`held`·`link`)은 화면 없이 시험하고, 그리기와 창 동작은 `gui` 기능일 때만 빌드된다.

pub mod context;
pub mod dialog_model;
pub mod fork_runner;
pub mod held;
pub mod link;
pub mod mcp_server;
pub mod read;
pub mod store;
pub mod watchdogs;

#[cfg(feature = "gui")]
pub mod actions;
#[cfg(feature = "gui")]
pub mod dialog;
#[cfg(feature = "gui")]
pub mod held_actions;
#[cfg(feature = "gui")]
pub mod link_actions;
#[cfg(feature = "gui")]
pub mod tab_button;
#[cfg(feature = "gui")]
pub mod terminal_actions;
#[cfg(feature = "gui")]
pub mod watchdog_actions;
