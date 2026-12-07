//! 본 창의 위치·크기·최대화 여부를 저장하는 쪽: 창이 옮겨지거나 커지다 조용해지면 저장하고, 창을 닫을 때도 저장한다.
//!
//! 저장한 값을 읽어 창을 여는 일은 `main.rs`가 하고, 그 값이 쓸 만한지 판단하는 규칙은 core의 `window_placement`가 쥔다.
use std::time::Duration;

use gpui_kit::{Context, Window, WindowBounds};
use paddock_core::theme::{sidebar, window_restore as limit};
use paddock_core::window_placement::{Rect, WindowPlacement};

use crate::window_view::WorkWindow;
use crate::{app_log, state_store, windows};

/// 창 위치 저장을 미루는 기다림의 이름.
const SAVE_WAIT: &str = "window placement";

impl WorkWindow {
    /// 창이 옮겨지거나 커졌다: 움직임이 `SAVE_QUIET_MILLIS` 동안 멈추면 그때 한 번 저장한다(끄는 동안 매번 쓰지 않는다).
    pub(crate) fn save_window_placement_soon(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !windows::is_offscreen() {
            let token = self.quiet.note(SAVE_WAIT);
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(limit::SAVE_QUIET_MILLIS)).await;
                let _ = this.update_in(cx, |this, window, _| {
                    if this.quiet.is_latest(SAVE_WAIT, token) {
                        this.save_window_placement(window);
                    }
                });
            })
            .detach();
        }
    }

    /// 지금 창의 위치·크기·최대화 여부를 저장한다. 화면 밖에 띄우는 자동 점검 창은 사용자의 저장값을 덮지 않도록 저장하지 않는다.
    /// 전체 화면은 최대화로 저장한다(다음에는 최대화 창으로 열린다).
    pub(crate) fn save_window_placement(
        &mut self,
        window: &Window,
    ) {
        if !windows::is_offscreen() {
            self.quiet.forget(SAVE_WAIT);
            let (bounds, maximized) = match window.window_bounds() {
                WindowBounds::Windowed(bounds) => (bounds, false),
                WindowBounds::Maximized(bounds) | WindowBounds::Fullscreen(bounds) => (bounds, true),
            };
            let placement = WindowPlacement {
                bounds: Rect {
                    left: f32::from(bounds.origin.x),
                    top: f32::from(bounds.origin.y),
                    width: f32::from(bounds.size.width),
                    height: f32::from(bounds.size.height),
                },
                maximized,
                // 기본 폭이면 저장하지 않는다(파일에 없으면 기본 폭이다).
                sidebar_width: (self.sidebar_width != sidebar::DEFAULT_WIDTH).then_some(self.sidebar_width),
            };
            if let Err(error) = state_store::save_window(&placement) {
                app_log::event(&format!("could not save window.json: {error}"));
            }
        }
    }
}
