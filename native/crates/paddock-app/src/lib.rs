//! Paddock 앱 본체: 데몬 실행·연결, 터미널 세션과 화면 격자, 격자 그리기, Work 목록·탭·종료 묻기·상태 복원.
//!
//! 창 없이 시험할 수 있는 부분(데몬 실행·연결, 세션, 격자, 탭 순서, 저장 상태)은 항상 빌드되고,
//! GPUI로 그리는 부분은 `gui` 기능일 때만 빌드된다.

pub mod accounts;
pub mod agent_view;
pub mod another_ai;
pub mod app_log;
#[cfg(all(feature = "gui", target_os = "macos"))]
pub mod app_menu;
#[cfg(feature = "automation")]
pub mod automation;
#[cfg(feature = "gui")]
pub mod chrome;
pub mod daemon_client;
pub mod daemon_launch;
#[cfg(feature = "gui")]
pub mod detached_file;
#[cfg(feature = "gui")]
pub mod detached_window;
pub mod done_notice;
#[cfg(feature = "gui")]
pub mod done_sound;
pub mod fatal_report;
pub mod files;
pub mod git;
#[cfg(feature = "gui")]
pub mod icons;
#[cfg(target_os = "macos")]
pub mod login_environment;
pub mod look;
#[cfg(feature = "gui")]
pub mod overlay;
#[cfg(feature = "gui")]
pub mod panes;
pub mod platform_keys;
pub mod quick_open;
pub mod quick_settings;
pub mod quit_policy;
#[cfg(feature = "gui")]
pub mod quit_prompt;
pub mod remote;
pub mod remote_launch;
pub mod restore;
pub mod scm;
pub mod search;
pub mod settings;
pub mod shell_choice;
#[cfg(feature = "gui")]
pub mod sidebar_resize;
pub mod single_instance;
pub mod startup;
pub mod state_store;
#[cfg(feature = "gui")]
pub mod tab_drag;
pub mod tab_drag_model;
#[cfg(feature = "gui")]
pub mod tabs;
pub mod terminal;
pub mod terminal_link;
#[cfg(feature = "gui")]
pub mod titlebar;
pub mod usage;
#[cfg(feature = "gui")]
pub mod view_bar;
#[cfg(feature = "gui")]
pub mod waiting_flow;
pub mod waiting_model;
#[cfg(feature = "gui")]
pub mod wheel_zoom;
#[cfg(all(feature = "gui", feature = "automation"))]
pub mod window_automation;
#[cfg(feature = "gui")]
pub mod window_restore;
#[cfg(feature = "gui")]
pub mod window_view;
#[cfg(feature = "gui")]
pub mod windows;
pub mod work;
pub mod workspace;

#[cfg(test)]
pub(crate) mod test_support;
