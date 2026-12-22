//! 빠른 설정 패널의 창 동작: 패널 열기·닫기, 선택지·단계·토글 변경과 네이티브 설정 저장·즉시 반영.
//!
//! 줄 구성과 선택지 규칙은 `model`, 그리기는 `panel`이 맡고, 여기는 `WorkWindow` 상태와 설정 저장을 잇는다.
use gpui_kit::{Context, Window};
use paddock_core::settings_text::{step_font_size, step_memory_notice_mb, step_sidebar_indent, step_zoom_level};
use serde_json::Value;

use super::model::{Field, QuickState, Row, setting_of};
use crate::app_log;
use crate::settings::{Settings, key, write_native};
use crate::usage::data::StatusItems;
use crate::window_view::WorkWindow;

impl WorkWindow {
    /// 보기 줄 톱니: 빠른 설정 패널을 열거나 닫는다.
    pub(crate) fn toggle_quick_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quick.open {
            self.close_quick_settings(window, cx);
        } else {
            self.menu = None;
            self.installed_fonts = cx.text_system().all_font_names();
            self.quick_settings = Settings::load();
            self.editor_settings = crate::files::editing::EditorSettings::load();
            self.quick = QuickState { open: true, ..QuickState::default() };
            cx.notify();
        }
    }

    pub(crate) fn close_quick_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quick.open {
            self.quick = QuickState::default();
            self.focus_selected(window, cx);
            cx.notify();
        }
    }

    /// 이 컴퓨터에 설치된 글꼴 이름들(패널을 연 때 읽은 것).
    pub(crate) fn installed_fonts(&self) -> &[String] {
        &self.installed_fonts
    }

    /// 패널이 보여 주는 설정(패널을 열 때, 그리고 값을 바꿀 때 다시 읽는다).
    pub(crate) fn quick_settings(&self) -> &Settings {
        &self.quick_settings
    }

    /// 선택상자의 선택지를 펼치거나 접는다. 하나만 펼쳐 둔다.
    pub(crate) fn quick_expand(
        &mut self,
        field: Field,
        cx: &mut Context<Self>,
    ) {
        self.quick.recording = None;
        self.quick.expanded = if self.quick.expanded == Some(field) { None } else { Some(field) };
        cx.notify();
    }

    /// 선택상자에서 고른 값을 네이티브 설정 파일에 쓰고 바로 적용한다.
    pub(crate) fn quick_choose(
        &mut self,
        field: Field,
        value: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (key, value) = setting_of(field, &value);
        self.quick.expanded = None;
        self.apply_setting(key, value, cx);
    }

    /// ± 단추: 배율 단계나 터미널 글꼴 크기를 한 칸 바꾼다.
    pub(crate) fn quick_step(
        &mut self,
        row: Row,
        delta: i32,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 단축키는 패널을 연 적이 없어도 여기로 오고 그때 `quick_settings`는 기본값이다: 저장된 값에서 계산하도록 다시 읽는다.
        self.quick_settings = Settings::load();
        let settings = &self.quick_settings;
        match row {
            Row::Zoom => {
                let level = step_zoom_level(settings.zoom_level(), delta);
                // 한도에서 키를 반복하면 값이 그대로라 저장·다시 그리기를 건너뛴다.
                if level != settings.zoom_level() {
                    self.apply_setting(key::ZOOM_LEVEL, Value::from(level as i64), cx);
                }
            }
            Row::FontSize => {
                let size = step_font_size(settings.values().terminal_font_size(), delta);
                self.apply_setting(key::TERMINAL_FONT_SIZE, Value::from(size), cx);
            }
            Row::SidebarIndent => {
                let indent = step_sidebar_indent(settings.values().sidebar_indent(), delta);
                self.apply_setting(key::SIDEBAR_INDENT, Value::from(indent), cx);
            }
            Row::MemoryNoticeMinimumMb => {
                let minimum = step_memory_notice_mb(settings.values().memory_notice_minimum_mb(), delta);
                self.apply_setting(key::MEMORY_NOTICE_MINIMUM_MB, Value::from(minimum), cx);
            }
            _ => {}
        }
    }

    /// 에이전트 완료 소리를 켜고 끈다. 다음 완료부터 적용된다.
    pub(crate) fn quick_toggle_sound(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on = self.quick_settings.agent_done_sound();
        self.apply_setting(key::AGENT_DONE_SOUND, Value::Bool(!on), cx);
    }

    /// 상태 줄 항목(Claude·Codex·Antigravity usage·Memory) 하나를 켜고 끈다. 끄면 그 묶음만 상태 줄에서 빠지고 원래 설정은 그대로다.
    pub(crate) fn quick_toggle_status_item(
        &mut self,
        row: Row,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(item_key) = row.status_item_key() {
            let on = self.quick_settings.values().status_item(item_key);
            self.apply_setting(item_key, Value::Bool(!on), cx);
        }
    }

    /// 메모리 안내(메모리가 부족할 때 Claude Code 에이전트에게 알리는 훅)를 켜고 끈다. 바꾼 뒤 시작하는 Claude부터 적용된다.
    pub(crate) fn quick_toggle_memory_notice(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on = self.quick_settings.values().memory_notice();
        self.apply_setting(key::MEMORY_NOTICE, Value::Bool(!on), cx);
    }

    /// 에이전트 상태 훅(WSL 터미널의 Claude Code가 작업 중·입력 대기·끝남을 알리는 훅)을 켜고 끈다. 바꾼 뒤 시작하는 Claude부터 적용된다.
    pub(crate) fn quick_toggle_agent_status(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on = self.quick_settings.values().agent_status_hook();
        self.apply_setting(key::AGENT_STATUS_HOOK, Value::Bool(!on), cx);
    }

    /// 터미널에서 고른 글자를 바로 복사하는 설정을 켜고 끈다. 다음 선택부터 적용된다.
    pub(crate) fn quick_toggle_copy_on_selection(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on = self.quick_settings.values().copy_on_selection();
        self.apply_setting(key::COPY_ON_SELECTION, Value::Bool(!on), cx);
    }

    /// 설정 하나를 네이티브 설정 파일에 쓰고, 화면 모양(테마·배율·글꼴)을 다시 읽어 모든 보기에 바로 적용한다.
    /// 터미널 칸 수는 다음 그리기에서 새 글꼴 크기로 다시 계산되고 데몬에 알려진다. 쓰지 못하면 상태 줄에 알린다.
    pub(crate) fn apply_setting(
        &mut self,
        key: &str,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        // 다른 줄을 조작하면 새 단축키를 기다리던 것은 그만둔다.
        self.quick.recording = None;
        match write_native(key, value) {
            Ok(()) => {
                self.quick_settings = Settings::load();
                self.waiting_flow.chord = self.quick_settings.values().next_waiting_shortcut();
                self.editor_settings = crate::files::editing::EditorSettings::load();
                self.usage.set_items(StatusItems::from_settings(self.quick_settings.values()));
                self.setup_after_setting(key);
                crate::look::reload();
                crate::chrome::sync_component_theme(cx);
            }
            Err(error) => {
                app_log::event(&format!("could not save the setting {key}: {:?}", error.kind()));
                self.status = Some(format!("Could not save the setting: {error}"));
            }
        }
        cx.notify();
    }
}
