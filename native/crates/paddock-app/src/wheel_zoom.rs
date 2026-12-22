//! Ctrl+마우스 휠 화면 배율을 창에 연결하는 조각. 본 창과 분리 창이 함께 쓴다.
//!
//! 창의 어느 곳에서 굴려도 앱이 먼저 받아야 하므로(터미널 스크롤백·마우스 보고·목록 스크롤보다 앞), 요소의 휠 처리기가 아니라
//! 창의 마우스 처리기를 캡처 단계에 건다. 캡처 단계는 먼저 등록한 처리기부터 부르고 모든 처리기의 평상(bubble) 단계보다 앞선다.
//! 그래서 이 조각은 창 뿌리의 첫 자식으로 넣는다.

use std::time::Instant;

use gpui_kit::{
    Context, DispatchPhase, IntoElement, ScrollDelta, ScrollWheelEvent, Styled, WeakEntity, Window, canvas,
};
use paddock_core::app_shortcut::{AppShortcut, PreviewShortcut};
use paddock_core::wheel_zoom::{WheelDelta, WheelZoom, ZoomStep, is_zoom_wheel};

/// 배율 휠을 받는 창의 뿌리 보기.
pub(crate) trait WheelZoomTarget: Sized + 'static {
    /// 이 창의 휠 이벤트를 단계로 바꾸는 상태.
    fn wheel_zoom(&mut self) -> &mut WheelZoom;

    /// 배율 키를 눌렀을 때와 같은 일을 한 단계 한다. 배율 키가 듣지 않는 상태면 아무것도 하지 않는다.
    fn zoom_by_wheel(
        &mut self,
        step: ZoomStep,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
}

/// 그 방향의 배율 키가 하는 일: PDF 탭이 활성일 때의 것과, 아니면 창 전체에 하는 것.
pub(crate) fn zoom_shortcuts(step: ZoomStep) -> (PreviewShortcut, AppShortcut) {
    match step {
        ZoomStep::In => (PreviewShortcut::ZoomIn, AppShortcut::ZoomIn),
        ZoomStep::Out => (PreviewShortcut::ZoomOut, AppShortcut::ZoomOut),
    }
}

/// 창의 배율 휠을 가로채는 보이지 않는 요소. Ctrl만 눌린 휠은 단계가 되지 않아도 거둬 다른 곳에 가지 않게 하고, 그 밖의 휠은 건드리지 않는다.
pub(crate) fn wheel_zoom_catcher<View: WheelZoomTarget>(view: WeakEntity<View>) -> impl IntoElement {
    canvas(
        |bounds, _window, _cx| bounds,
        move |_bounds, _prepaint, window, _cx| {
            window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                let modifiers = event.modifiers;
                if phase == DispatchPhase::Capture
                    && is_zoom_wheel(modifiers.control, modifiers.shift, modifiers.alt, modifiers.platform)
                {
                    cx.stop_propagation();
                    let delta = match event.delta {
                        ScrollDelta::Lines(lines) => WheelDelta::Lines(lines.y),
                        ScrollDelta::Pixels(pixels) => WheelDelta::Pixels(f32::from(pixels.y)),
                    };
                    let _ = view.update(cx, |this, cx| {
                        if let Some(step) = this.wheel_zoom().step(delta, Instant::now()) {
                            this.zoom_by_wheel(step, window, cx);
                        }
                    });
                }
            });
        },
    )
    .absolute()
    .size_full()
}
