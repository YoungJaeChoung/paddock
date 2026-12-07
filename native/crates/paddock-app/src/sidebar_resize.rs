//! 사이드바 폭 조절: 사이드바와 본문 사이 경계선을 끌어 폭을 바꾸고, 바꾼 폭을 창 상태 파일(window.json)에 남긴다.
//!
//! 보이는 선은 1px이고 잡는 영역은 선 양옆 4px씩이다. 마우스를 올리거나 끌면 선이 강조색이 된다.
//! 폭의 허용 범위와 저장값 읽기 규칙은 core의 `window_placement`가 쥔다.
use gpui_kit::{
    Context, InteractiveElement, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Styled, Window, div,
};
use paddock_core::theme::{sidebar, split};
use paddock_core::window_placement::clamp_sidebar_width;

use crate::chrome::zpx;
use crate::look::colors;
use crate::terminal::paint::hsla;
use crate::window_view::WorkWindow;

/// 끌고 있는 사이드바 경계선. 끌기를 시작한 자리와 그때의 폭을 기준으로 끈 거리만큼 폭을 바꾼다.
pub(crate) struct SidebarDrag {
    /// 누른 자리의 창 안 x 좌표(화면 크기 단위).
    start_x: f32,
    /// 끌기를 시작할 때의 폭(논리 px).
    start_width: f32,
}

impl WorkWindow {
    /// 경계선을 눌렀다: 지금 폭을 기준으로 끌기를 시작한다.
    fn begin_sidebar_drag(
        &mut self,
        position_x: f32,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_drag = Some(SidebarDrag { start_x: position_x, start_width: self.sidebar_width });
        cx.notify();
    }

    /// 마우스가 움직이면 끌고 있는 경계선을 따라 폭을 바꾼다. 왼쪽 단추가 떨어져 있으면(창 밖에서 놓은 경우) 끌기를 끝낸다.
    pub(crate) fn drag_sidebar(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.end_sidebar_drag(window, cx);
        } else if let Some(drag) = &self.sidebar_drag {
            // 끈 거리는 화면 크기 단위라 배율로 나눠 논리 px로 바꾼다.
            let delta = (f32::from(event.position.x) - drag.start_x) / crate::look::zoom();
            let width = clamp_sidebar_width(drag.start_width + delta);
            if width != self.sidebar_width {
                self.sidebar_width = width;
                cx.notify();
            }
        }
    }

    /// 마우스를 놓으면 끌기를 끝내고 바뀐 폭을 저장한다.
    pub(crate) fn end_sidebar_drag(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar_drag.take().is_some() {
            self.save_window_placement(window);
            cx.notify();
        }
    }

    /// 사이드바 경계선의 잡는 영역. 본문 칸의 왼쪽 가장자리(보이는 1px 선 바로 오른쪽)에 겹쳐 놓고,
    /// 마우스를 올리거나 끄는 동안만 가운데 1px을 강조색으로 칠한다. 평소의 선은 `split_line`색으로 따로 그려져 있다.
    pub(crate) fn sidebar_divider(
        &self,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let active = self.sidebar_drag.is_some();
        let line = div().w(zpx(sidebar::SPLIT_WIDTH)).h_full();
        let line = if active { line.bg(hsla(colors().accent)) } else { line };
        div()
            .absolute()
            .group("sidebar-divider")
            .top_0()
            .bottom_0()
            .left_0()
            // 잡는 영역의 가운데가 보이는 선(바로 왼쪽 1px)의 가운데에 오게 한다.
            .ml(zpx(-(split::HIT_WIDTH + sidebar::SPLIT_WIDTH) / 2.0))
            .w(zpx(split::HIT_WIDTH))
            .flex()
            .items_center()
            .justify_center()
            .cursor_col_resize()
            .child(line.group_hover("sidebar-divider", |style| style.bg(hsla(colors().accent))))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    // 경계선을 잡는 누름이 이웃 칸으로 번지지 않게 한다.
                    cx.stop_propagation();
                    this.begin_sidebar_drag(f32::from(event.position.x), cx);
                }),
            )
    }
}
