//! 터미널을 찾고 보이는 동작: 이름 확인, 창 앞으로 가져오기.
use std::sync::atomic::Ordering;

use gpui_kit::{Context, Window};

use crate::window_view::WorkWindow;

impl WorkWindow {
    /// 터미널 `id`의 이름. 탭이 닫혔거나 프로그램이 끝나 글을 받을 수 없으면 None이다.
    pub(crate) fn open_terminal_name(
        &self,
        id: u32,
    ) -> Option<String> {
        self.workspace
            .tab(id)
            .filter(|tab| !tab.content.session.grid.shared.exited.load(Ordering::Relaxed))
            .map(|_| self.workspace.name(id).to_string())
    }

    /// 터미널 `id`를 고르고, 그 터미널이 있는 창을 앞으로 가져온다(다른 창에 떼어 낸 터미널일 수 있다).
    pub(crate) fn show_terminal(
        &mut self,
        id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_tab(id, window, cx);
        if self.workspace.is_detached(id) {
            self.activate_detached(id, cx);
        } else {
            self.activate_main(window);
        }
    }
}
