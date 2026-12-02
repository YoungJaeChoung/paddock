//! 앱이 직접 그린 선 그림 아이콘(16×16 SVG)과, 그 그림을 부품 라이브러리 아이콘과 함께 내주는 자산 출처.
//!
//! 톱니·새로 고침·검색 같은 단추 그림을 글꼴 글자(`⚙`·`↻`·`⌕`)로 그리면 글꼴마다 모양이 다르고, 주 글꼴에 없는 글자는 대체 글꼴로
//! 그려져 뭉개진다. 그래서 같은 선 굵기의 SVG를 실행 파일에 넣고 글자 색으로 칠한다.
use std::borrow::Cow;

use gpui_kit::assets::Assets;
use gpui_kit::{AssetSource, SharedString, Styled, Svg, svg};

use crate::chrome::zpx;
use crate::terminal::paint::hsla;

/// 앱이 그린 아이콘. 자산 경로는 `paddock-icons/<이름>.svg`다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Settings,
    FilePlus,
    FolderPlus,
    Refresh,
    Search,
    Folder,
    FolderOpen,
    File,
    ChevronRight,
    ChevronDown,
    Terminal,
    Fetch,
    Pull,
    Push,
    Stash,
    StashPop,
}

impl Icon {
    /// 모든 아이콘. 자산 목록과 시험이 쓴다.
    pub const ALL: [Self; 16] = [
        Self::Settings,
        Self::FilePlus,
        Self::FolderPlus,
        Self::Refresh,
        Self::Search,
        Self::Folder,
        Self::FolderOpen,
        Self::File,
        Self::ChevronRight,
        Self::ChevronDown,
        Self::Terminal,
        Self::Fetch,
        Self::Pull,
        Self::Push,
        Self::Stash,
        Self::StashPop,
    ];

    /// 자산 경로.
    pub fn path(self) -> &'static str {
        match self {
            Self::Settings => "paddock-icons/settings.svg",
            Self::FilePlus => "paddock-icons/file-plus.svg",
            Self::FolderPlus => "paddock-icons/folder-plus.svg",
            Self::Refresh => "paddock-icons/refresh.svg",
            Self::Search => "paddock-icons/search.svg",
            Self::Folder => "paddock-icons/folder.svg",
            Self::FolderOpen => "paddock-icons/folder-open.svg",
            Self::File => "paddock-icons/file.svg",
            Self::ChevronRight => "paddock-icons/chevron-right.svg",
            Self::ChevronDown => "paddock-icons/chevron-down.svg",
            Self::Terminal => "paddock-icons/terminal.svg",
            Self::Fetch => "paddock-icons/fetch.svg",
            Self::Pull => "paddock-icons/pull.svg",
            Self::Push => "paddock-icons/push.svg",
            Self::Stash => "paddock-icons/stash.svg",
            Self::StashPop => "paddock-icons/stash-pop.svg",
        }
    }

    /// SVG 원문(실행 파일에 들어 있다).
    fn bytes(self) -> &'static [u8] {
        match self {
            Self::Settings => include_bytes!("../assets/icons/settings.svg"),
            Self::FilePlus => include_bytes!("../assets/icons/file-plus.svg"),
            Self::FolderPlus => include_bytes!("../assets/icons/folder-plus.svg"),
            Self::Refresh => include_bytes!("../assets/icons/refresh.svg"),
            Self::Search => include_bytes!("../assets/icons/search.svg"),
            Self::Folder => include_bytes!("../assets/icons/folder.svg"),
            Self::FolderOpen => include_bytes!("../assets/icons/folder-open.svg"),
            Self::File => include_bytes!("../assets/icons/file.svg"),
            Self::ChevronRight => include_bytes!("../assets/icons/chevron-right.svg"),
            Self::ChevronDown => include_bytes!("../assets/icons/chevron-down.svg"),
            Self::Terminal => include_bytes!("../assets/icons/terminal.svg"),
            Self::Fetch => include_bytes!("../assets/icons/fetch.svg"),
            Self::Pull => include_bytes!("../assets/icons/pull.svg"),
            Self::Push => include_bytes!("../assets/icons/push.svg"),
            Self::Stash => include_bytes!("../assets/icons/stash.svg"),
            Self::StashPop => include_bytes!("../assets/icons/stash-pop.svg"),
        }
    }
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
        match Icon::ALL.into_iter().find(|icon| icon.path() == path) {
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
            Icon::ALL.into_iter().map(Icon::path).filter(|name| name.starts_with(path)).map(SharedString::from),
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
}
