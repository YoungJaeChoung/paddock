//! 본 창의 위치·크기·최대화 여부와 사이드바 폭을 파일 글로 저장하고, 다음 시작에 그대로 열어도 되는지 판단하는 규칙.
//!
//! 화면 목록은 호출자가 준다. 창을 만들고 화면 정보를 읽는 일은 호출자가 맡고, 여기서는 계산만 한다.
use serde_json::{Value, json};

use crate::theme::sidebar;
use crate::theme::window_restore as limit;

/// 화면 전체 좌표(논리 px)의 사각형. 창의 바깥 사각형이거나 화면 하나다.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    fn right(&self) -> f32 {
        self.left + self.width
    }

    fn bottom(&self) -> f32 {
        self.top + self.height
    }
}

/// 저장하는 창 상태. `bounds`는 최대화 중이면 최대화를 풀었을 때의 사각형이다.
/// `sidebar_width`는 사용자가 끌어 바꾼 사이드바 폭(논리 px)이고, 바꾼 적이 없거나 옛 파일이면 None(기본 폭)이다.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowPlacement {
    pub bounds: Rect,
    pub maximized: bool,
    pub sidebar_width: Option<f32>,
}

/// 사이드바 폭을 허용 범위(`sidebar::MIN_WIDTH`~`sidebar::MAX_WIDTH`)로 맞춘다. 끌기와 저장값 읽기가 같은 범위를 쓴다.
///
/// Examples
/// --------
/// | 폭    | 결과  |
/// |-------|-------|
/// | 100   | 180   |
/// | 300   | 300   |
/// | 900   | 520   |
pub fn clamp_sidebar_width(width: f32) -> f32 {
    width.clamp(sidebar::MIN_WIDTH, sidebar::MAX_WIDTH)
}

/// 창을 열 방법. `origin`이 None이면 화면 가운데에 연다.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Restore {
    pub origin: Option<(f32, f32)>,
    pub size: (f32, f32),
    pub maximized: bool,
    /// 저장한 자리의 위쪽 띠가 들어 있는 화면(`displays`의 순번). 창은 그 화면에서 열어야 배율이 맞다. 가운데에 열 때는 None(주 화면).
    pub display: Option<usize>,
}

/// 저장할 글(JSON).
pub fn serialize(placement: &WindowPlacement) -> String {
    let bounds = placement.bounds;
    let mut document = json!({
        "x": bounds.left,
        "y": bounds.top,
        "width": bounds.width,
        "height": bounds.height,
        "maximized": placement.maximized,
    });
    if let Some(width) = placement.sidebar_width {
        document["sidebar_width"] = json!(width);
    }
    document.to_string()
}

/// 저장한 글에서 창 상태를 읽는다. 깨졌거나 숫자가 아니거나 크기가 0 이하이면 None이다(파일이 없는 것과 같게 본다).
///
/// Examples
/// --------
/// | 글                                                          | 결과           |
/// |-------------------------------------------------------------|----------------|
/// | `{"x":10,"y":20,"width":900,"height":600,"maximized":true}`  | 그 상태        |
/// | `{"x":10,"y":20,"width":900,"height":600}`                   | 최대화 아님·기본 사이드바 폭 |
/// | `{"x":10,"y":20,"width":900,"height":600,"sidebar_width":300}` | 사이드바 폭 300 |
/// | `{"x":10,"y":20,"width":0,"height":600}`                     | None           |
/// | `{oops`                                                     | None           |
pub fn parse(text: &str) -> Option<WindowPlacement> {
    let document: Value = serde_json::from_str(text).ok()?;
    let number = |name: &str| document.get(name).and_then(Value::as_f64).filter(|value| value.is_finite());
    let (left, top) = (number("x")? as f32, number("y")? as f32);
    let (width, height) = (number("width")? as f32, number("height")? as f32);
    let maximized = document.get("maximized").and_then(Value::as_bool).unwrap_or(false);
    // 사이드바 폭은 없는 옛 파일이나 숫자가 아닌 값이면 None이고, 범위 밖이면 범위 안으로 맞춘다.
    let sidebar_width = number("sidebar_width").map(|width| clamp_sidebar_width(width as f32));
    (width > 0.0 && height > 0.0).then_some(WindowPlacement {
        bounds: Rect { left, top, width, height },
        maximized,
        sidebar_width,
    })
}

/// 저장한 창 상태를 어떻게 열지 정한다. 창 위쪽 띠가 연결된 화면 어딘가에 충분히 보이면 저장한 자리 그대로 열고,
/// 아니면(떼어 낸 모니터에 있던 창) 크기만 지키고 가운데에 연다. 크기는 최소 크기 이상으로, 가운데에 열 때는 첫 화면 안으로 맞춘다.
///
/// `displays`는 연결된 화면의 사각형이고 첫째가 주 화면이다. 비어 있으면 판단할 수 없으므로 저장한 자리를 믿는다.
///
/// Examples
/// --------
/// | 저장한 창 (x, y, w, h) | 화면                | 결과                         |
/// |------------------------|---------------------|------------------------------|
/// | (100, 80, 900, 600)    | (0, 0, 1920, 1080)  | 그 자리 그대로               |
/// | (2000, 80, 900, 600)   | (0, 0, 1920, 1080)  | 가운데, 900×600              |
/// | (1900, 80, 900, 600)   | (0, 0, 1920, 1080)  | 가운데(띠가 20px만 보임)     |
/// | (-300, 80, 900, 600)   | (0, 0, 1920, 1080)  | 그 자리 그대로(띠 600px 보임)|
/// | (100, 80, 3000, 2000)  | (0, 0, 1920, 1080)  | 그 자리, 3000×2000           |
pub fn resolve(
    saved: &WindowPlacement,
    displays: &[Rect],
) -> Restore {
    let bounds = saved.bounds;
    let size = (bounds.width.max(limit::MIN_WIDTH), bounds.height.max(limit::MIN_HEIGHT));
    let strip =
        Rect { left: bounds.left, top: bounds.top, width: size.0, height: limit::TITLE_STRIP_HEIGHT.min(size.1) };
    let display = displays.iter().position(|display| strip_is_visible_on(&strip, display));
    if display.is_some() || displays.is_empty() {
        Restore { origin: Some((bounds.left, bounds.top)), size, maximized: saved.maximized, display }
    } else {
        // 가운데에 열 때는 첫 화면보다 크지 않게 맞춘다.
        let size = displays.first().map_or(size, |main| (size.0.min(main.width), size.1.min(main.height)));
        Restore { origin: None, size, maximized: saved.maximized, display: None }
    }
}

/// 창 위쪽 띠 `strip`이 `display`에 위아래로 통째로, 좌우로 `MIN_VISIBLE_WIDTH`(띠가 더 좁으면 띠 폭) 이상 들어 있는지.
fn strip_is_visible_on(
    strip: &Rect,
    display: &Rect,
) -> bool {
    let overlap_width = strip.right().min(display.right()) - strip.left.max(display.left);
    let inside_vertically = strip.top >= display.top && strip.bottom() <= display.bottom();
    inside_vertically && overlap_width >= limit::MIN_VISIBLE_WIDTH.min(strip.width)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect { left: 0.0, top: 0.0, width: 1920.0, height: 1080.0 };
    const SECOND: Rect = Rect { left: 1920.0, top: 0.0, width: 1280.0, height: 1024.0 };

    fn placement(
        left: f32,
        top: f32,
        width: f32,
        height: f32,
    ) -> WindowPlacement {
        WindowPlacement { bounds: Rect { left, top, width, height }, maximized: false, sidebar_width: None }
    }

    #[test]
    fn test_a_saved_placement_roundtrips_with_the_maximized_flag() {
        for maximized in [false, true] {
            let saved = WindowPlacement { maximized, ..placement(-120.5, 40.0, 900.0, 600.0) };
            assert_eq!(parse(&serialize(&saved)), Some(saved));
        }
    }

    #[test]
    fn test_the_sidebar_width_roundtrips_and_a_missing_or_out_of_range_value_is_handled() {
        let saved = WindowPlacement { sidebar_width: Some(333.0), ..placement(10.0, 20.0, 900.0, 600.0) };
        assert_eq!(parse(&serialize(&saved)), Some(saved));
        assert!(!serialize(&placement(10.0, 20.0, 900.0, 600.0)).contains("sidebar_width"), "no choice adds nothing");
        let old = r#"{"x":1,"y":2,"width":900,"height":600}"#;
        assert_eq!(parse(old).unwrap().sidebar_width, None);
        let wide = r#"{"x":1,"y":2,"width":900,"height":600,"sidebar_width":9000}"#;
        assert_eq!(parse(wide).unwrap().sidebar_width, Some(sidebar::MAX_WIDTH));
        let text = r#"{"x":1,"y":2,"width":900,"height":600,"sidebar_width":"wide"}"#;
        assert_eq!(parse(text).unwrap().sidebar_width, None);
        assert_eq!([100.0, 300.0, 900.0].map(clamp_sidebar_width), [sidebar::MIN_WIDTH, 300.0, sidebar::MAX_WIDTH]);
    }

    #[test]
    fn test_broken_or_unusable_text_reads_as_nothing_saved() {
        for text in
            ["", "{oops", "[1]", r#"{"x":1,"y":2,"width":0,"height":5}"#, r#"{"x":"a","y":2,"width":9,"height":5}"#]
        {
            assert_eq!(parse(text), None, "{text}");
        }
        assert!(!parse(r#"{"x":1,"y":2,"width":900,"height":600}"#).unwrap().maximized);
    }

    #[test]
    fn test_a_placement_on_a_connected_screen_opens_where_it_was() {
        let restore = resolve(&placement(100.0, 80.0, 900.0, 600.0), &[SCREEN]);
        assert_eq!(
            restore,
            Restore { origin: Some((100.0, 80.0)), size: (900.0, 600.0), maximized: false, display: Some(0) }
        );
    }

    #[test]
    fn test_a_placement_on_a_second_screen_is_kept_while_that_screen_is_connected() {
        let saved = placement(2100.0, 60.0, 900.0, 600.0);
        let kept = resolve(&saved, &[SCREEN, SECOND]);
        assert_eq!((kept.origin, kept.display), (Some((2100.0, 60.0)), Some(1)));
        let centered = resolve(&saved, &[SCREEN]);
        assert_eq!((centered.origin, centered.size), (None, (900.0, 600.0)));
    }

    #[test]
    fn test_a_window_hanging_off_the_edge_stays_while_enough_of_its_top_strip_is_visible() {
        assert_eq!(resolve(&placement(-300.0, 80.0, 900.0, 600.0), &[SCREEN]).origin, Some((-300.0, 80.0)));
        // 띠가 20px만 보이면 끌어 옮기기 어려우므로 가운데로 보낸다.
        assert_eq!(resolve(&placement(1900.0, 80.0, 900.0, 600.0), &[SCREEN]).origin, None);
        // 위로 벗어나 띠가 잘리면 가운데로 보낸다.
        assert_eq!(resolve(&placement(100.0, -20.0, 900.0, 600.0), &[SCREEN]).origin, None);
    }

    #[test]
    fn test_size_is_raised_to_the_minimum_and_a_centered_window_fits_the_main_screen() {
        let tiny = resolve(&placement(100.0, 80.0, 50.0, 40.0), &[SCREEN]);
        assert_eq!(tiny.size, (limit::MIN_WIDTH, limit::MIN_HEIGHT));
        let huge = resolve(&placement(5000.0, 80.0, 3000.0, 2000.0), &[SCREEN]);
        assert_eq!((huge.origin, huge.size), (None, (1920.0, 1080.0)));
    }

    #[test]
    fn test_maximized_survives_both_ways_of_opening_and_no_screen_info_trusts_the_saved_spot() {
        let saved = WindowPlacement { maximized: true, ..placement(100.0, 80.0, 900.0, 600.0) };
        assert!(resolve(&saved, &[SCREEN]).maximized);
        let lost = WindowPlacement { maximized: true, ..placement(9000.0, 80.0, 900.0, 600.0) };
        assert!(resolve(&lost, &[SCREEN]).maximized);
        assert_eq!(resolve(&lost, &[]).origin, Some((9000.0, 80.0)));
    }
}
