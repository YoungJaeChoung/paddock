//! 앱이 쓰는 그림 아이콘(SVG)과, 그 그림을 부품 라이브러리 아이콘과 함께 내주는 자산 출처.
//!
//! 단추·행 앞의 그림을 글꼴 글자(`⚙`·`↻`·`⌕`·`✕`)나 도형으로 그리면 글꼴마다 모양이 다르고, 주 글꼴에 없는 글자는 대체 글꼴로
//! 그려져 뭉개진다. 그래서 그림을 SVG로 실행 파일에 넣고 글자 색으로 칠한다.
//!
//! 그림의 원본은 VS Code의 codicons(@vscode/codicons 0.0.45)다. 기존 Electron 앱이 같은 그림을 글꼴로 그렸으므로, 같은 모양이 나오게
//! codicons의 SVG 파일을 이름 그대로 `assets/icons/`에 두었다. 라이선스는 `assets/icons/CODICONS-LICENSE`에 있다.
//! codicons에 없는 그림은 Windows 창 버튼 넷(`window-*`, 기존 앱 제목줄이 직접 그린 12×12 선)뿐이다.
//! Work 터미널 행 앞의 `›_` 표지는 그림이 아니라 글자로 그린다(`theme::folder_row::PROMPT_MARK`).
use std::borrow::Cow;

use gpui_kit::assets::Assets;
use gpui_kit::{AssetSource, SharedString, Styled, Svg, svg};

use crate::chrome::zpx;
use crate::terminal::paint::hsla;

/// 아이콘 목록에서 열거형·전체 목록·자산 경로·SVG 원문을 한 번에 만든다. 항목은 `변형 이름 => "파일 이름(.svg 제외)"`이다.
macro_rules! icons {
    ($($variant:ident => $stem:literal,)+) => {
        /// 앱이 그리는 아이콘. 자산 경로는 `paddock-icons/<파일 이름>.svg`다.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon {
            $($variant,)+
        }

        impl Icon {
            /// 모든 아이콘. 자산 목록과 시험이 쓴다.
            pub const ALL: &[Self] = &[$(Self::$variant,)+];

            /// 파일 이름(`assets/icons/<이름>.svg`에서 `.svg`를 뺀 것). codicons의 이름과 같다.
            pub fn stem(self) -> &'static str {
                match self {
                    $(Self::$variant => $stem,)+
                }
            }

            /// 자산 경로.
            pub fn path(self) -> &'static str {
                match self {
                    $(Self::$variant => concat!("paddock-icons/", $stem, ".svg"),)+
                }
            }

            /// SVG 원문(실행 파일에 들어 있다).
            fn bytes(self) -> &'static [u8] {
                match self {
                    $(Self::$variant => include_bytes!(concat!("../assets/icons/", $stem, ".svg")),)+
                }
            }
        }
    };
}

icons! {
    // -- 펼침·이동 --
    ChevronDown => "chevron-down",
    ChevronRight => "chevron-right",
    ChevronLeft => "chevron-left",
    // -- 파일·폴더 --
    Folder => "folder",
    FolderOpened => "folder-opened",
    File => "file",
    Repo => "repo",
    NewFile => "new-file",
    NewFolder => "new-folder",
    // -- 동작 --
    Search => "search",
    Refresh => "refresh",
    Add => "add",
    Remove => "remove",
    Ellipsis => "ellipsis",
    Close => "close",
    Check => "check",
    Discard => "discard",
    LinkExternal => "link-external",
    ZoomIn => "zoom-in",
    ZoomOut => "zoom-out",
    // -- 사이드바·보기 --
    LayoutSidebarLeft => "layout-sidebar-left",
    LayoutSidebarLeftOff => "layout-sidebar-left-off",
    ListTree => "list-tree",
    SourceControl => "source-control",
    DeviceMobile => "device-mobile",
    SettingsGear => "settings-gear",
    Account => "account",
    GitBranch => "git-branch",
    SplitHorizontal => "split-horizontal",
    SplitVertical => "split-vertical",
    // -- 소스 컨트롤 --
    RepoFetch => "repo-fetch",
    RepoPull => "repo-pull",
    RepoPush => "repo-push",
    GitStash => "git-stash",
    GitStashPop => "git-stash-pop",
    // -- codicons에 없는 그림 --
    WindowMinimize => "window-minimize",
    WindowMaximize => "window-maximize",
    WindowRestore => "window-restore",
    WindowClose => "window-close",
}

/// `icon`을 한 변 `size`(100% 배율의 px) 상자에 `color`로 그린다. 위에 올렸을 때 색을 바꾸려면 호출자가 `group_hover`를 붙인다.
pub fn icon(
    icon: Icon,
    size: f32,
    color: u32,
) -> Svg {
    svg().path(icon.path()).flex_none().w(zpx(size)).h(zpx(size)).text_color(hsla(color))
}

/// 앱 아이콘(`paddock-icons/`)은 직접 내주고, 나머지 경로는 부품 라이브러리의 아이콘 자산으로 넘긴다.
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(
        &self,
        path: &str,
    ) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        match Icon::ALL.iter().find(|icon| icon.path() == path) {
            Some(icon) => Ok(Some(Cow::Borrowed(icon.bytes()))),
            None => Assets.load(path),
        }
    }

    fn list(
        &self,
        path: &str,
    ) -> gpui_kit::Result<Vec<SharedString>> {
        let mut names = Assets.list(path)?;
        names.extend(
            Icon::ALL.iter().map(|icon| icon.path()).filter(|name| name.starts_with(path)).map(SharedString::from),
        );
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 모든 앱 아이콘이 자산 출처로 읽히고, 그 내용이 SVG다.
    #[test]
    fn test_every_app_icon_loads_as_an_svg() {
        for icon in Icon::ALL {
            let bytes = AppAssets.load(icon.path()).unwrap().expect("bundled icon");
            assert!(std::str::from_utf8(&bytes).unwrap().starts_with("<svg"), "{icon:?}");
        }
    }

    /// `assets/icons/`의 SVG 파일과 `Icon` 목록이 일대일이다: 목록에 없는 파일이 남거나 파일 없는 아이콘이 생기지 않는다.
    #[test]
    fn test_icon_files_match_the_icon_list() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons");
        let mut files: Vec<String> = std::fs::read_dir(&folder)
            .unwrap()
            .filter_map(|entry| entry.unwrap().file_name().into_string().ok())
            .filter_map(|name| name.strip_suffix(".svg").map(str::to_string))
            .collect();
        files.sort();
        let mut listed: Vec<String> = Icon::ALL.iter().map(|icon| icon.stem().to_string()).collect();
        listed.sort();
        assert_eq!(files, listed);
    }
}
