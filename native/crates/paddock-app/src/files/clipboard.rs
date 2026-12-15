//! 클립보드 항목(gpui)을 core가 아는 모양(`ClipboardPart`)으로 옮기는 어댑터. gpui 타입은 이 파일 밖으로 나가지 않는다.
use gpui_kit::{App, ClipboardEntry, ClipboardItem, ImageFormat};
use paddock_core::incoming::{ClipboardPart, ClipboardRetry, read_with_retry};
use paddock_core::paste_paths::ImageKind;

/// gpui 그림 형식을 core의 형식으로.
fn kind_of(format: ImageFormat) -> ImageKind {
    match format {
        ImageFormat::Png => ImageKind::Png,
        ImageFormat::Jpeg => ImageKind::Jpeg,
        ImageFormat::Gif => ImageKind::Gif,
        ImageFormat::Webp => ImageKind::Webp,
        ImageFormat::Svg => ImageKind::Svg,
        ImageFormat::Bmp => ImageKind::Bmp,
        _ => ImageKind::Other,
    }
}

/// 클립보드 항목의 부분들(글자·파일 목록·그림).
pub fn parts_of(item: &ClipboardItem) -> Vec<ClipboardPart> {
    item.entries()
        .iter()
        .map(|entry| match entry {
            ClipboardEntry::String(_) => ClipboardPart::Text,
            ClipboardEntry::ExternalPaths(paths) => {
                ClipboardPart::Paths(paths.paths().iter().map(|path| path.to_string_lossy().to_string()).collect())
            }
            ClipboardEntry::Image(image) => {
                ClipboardPart::Image { kind: kind_of(image.format), bytes: image.bytes.clone() }
            }
        })
        .collect()
}

/// 클립보드의 글자 부분. 글자 항목이 없거나 비어 있으면 None이다(파일 목록의 경로를 글자로 합쳐 주지 않는다).
pub fn text_of(item: &ClipboardItem) -> Option<String> {
    let text: String = item
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            ClipboardEntry::String(string) => Some(string.text.clone()),
            _ => None,
        })
        .collect();
    Some(text).filter(|text| !text.is_empty())
}

/// 클립보드를 읽는다. None이면 `ClipboardRetry::PAUSE`만큼 쉬고 다시 읽어 최대 `ClipboardRetry::N_ATTEMPTS`번 시도한다.
///
/// Windows에서 다른 프로그램이 클립보드를 잡고 있는 순간에는 gpui가 재시도 없이 None을 주기 때문에, 글자를 넣자마자 붙여넣기 키를 보내는 프로그램의 붙여넣기가 사라질 수 있다.
/// gpui는 잠김과 빈 클립보드를 둘 다 None으로 줘 구분할 수 없으므로, 빈 클립보드에서는 최대 40ms(쉬는 4번)를 쉬고 None이 된다.
/// 비동기로 미루지 않고 이 자리에서 기다린다: 뒤이어 온 키가 붙여넣기보다 먼저 셸에 가면 순서가 바뀌고, 보낸 프로그램이 클립보드를 곧 원래 내용으로 되돌릴 수 있다.
pub fn read_clipboard(cx: &App) -> Option<ClipboardItem> {
    read_with_retry(|| cx.read_from_clipboard(), || std::thread::sleep(ClipboardRetry::PAUSE))
}
