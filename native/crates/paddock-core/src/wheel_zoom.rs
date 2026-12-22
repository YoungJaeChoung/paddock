//! Ctrl+마우스 휠로 화면 배율을 바꾸는 규칙: 어떤 휠이 배율 휠인지, 휠 이벤트 몇 개가 배율 한 단계인지.

use std::time::{Duration, Instant};

mod limit {
    use std::time::Duration;

    /// 한 단계를 낸 뒤 다음 단계를 내기까지의 최소 간격. 한 번 굴림이 이벤트 여러 개로 와도 여러 단계로 튀지 않게 한다.
    pub(super) const MINIMUM_STEP_INTERVAL: Duration = Duration::from_millis(50);
    /// 픽셀 이벤트가 이보다 오래 끊기면 모아 둔 거리를 버린다(앞서 손짓의 자투리가 다음 손짓에 더해지지 않게).
    pub(super) const IDLE_RESET: Duration = Duration::from_millis(300);
    /// 픽셀 이벤트(트랙패드)에서 배율 한 단계가 되는 거리.
    pub(super) const PIXELS_PER_STEP: f32 = 40.0;
}

/// 휠 이벤트 하나의 세로 이동량. 양수는 위로 굴린 것이다.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WheelDelta {
    /// 줄 단위(눈금이 있는 마우스 휠). 크기는 운영체제마다 크게 달라(가속 0.1, 한 눈금 3) 방향만 쓴다.
    Lines(f32),
    /// 픽셀 단위(트랙패드).
    Pixels(f32),
}

/// 배율을 바꾸는 방향.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomStep {
    /// 한 단계 크게.
    In,
    /// 한 단계 작게.
    Out,
}

/// 휠을 굴릴 때 눌려 있던 수식 키가 배율 휠의 것인지.
///
/// Ctrl 하나만 눌렸을 때 참이다. 운영체제와 상관없이 Ctrl이다(macOS도 Cmd가 아니다 — 원격 접속으로 쓰는 사람이 같은 키를 그대로 쓴다).
/// 거짓인 휠은 배율과 무관하게 원래 받던 곳으로 간다.
///
/// Examples
/// --------
/// | 눌린 키        | 결과    |
/// |----------------|---------|
/// | Ctrl           | `true`  |
/// | Ctrl+Shift     | `false` |
/// | Ctrl+Alt       | `false` |
/// | Ctrl+Cmd(Win)  | `false` |
/// | Cmd · 없음     | `false` |
pub fn is_zoom_wheel(
    control: bool,
    shift: bool,
    alt: bool,
    command: bool,
) -> bool {
    control && !shift && !alt && !command
}

/// 배율 휠 이벤트를 배율 단계로 바꾸는 상태. 창마다 하나씩 둔다.
///
/// 휠과 트랙패드는 한 번의 손짓을 이벤트 여러 개로 보내므로, 이벤트마다 한 단계씩 바꾸면 배율이 끝까지 튄다.
/// 시각은 `step`의 인자로 받는다.
#[derive(Debug, Default)]
pub struct WheelZoom {
    /// 픽셀 이벤트에서 모은 거리(부호가 방향).
    pixels: f32,
    /// 마지막 픽셀 이벤트의 시각.
    last_pixel_at: Option<Instant>,
    /// 마지막으로 단계를 낸 시각.
    last_step_at: Option<Instant>,
}

impl WheelZoom {
    /// 휠 이벤트 하나를 받아, 이번에 배율을 바꿔야 하면 그 방향을 돌려준다.
    ///
    /// 이벤트 하나는 많아야 한 단계다. 마지막 단계 뒤 50ms 안의 이벤트는 단계를 내지 않는다.
    /// 줄 단위는 0이 아니면 크기와 무관하게 한 단계이고, 픽셀 단위는 같은 방향으로 40px가 모일 때마다 한 단계다.
    ///
    /// Examples
    /// --------
    /// | 앞선 상태             | 이벤트           | 결과        |
    /// |-----------------------|------------------|-------------|
    /// | 처음                  | `Lines(0.1)`     | `Some(In)`  |
    /// | 처음                  | `Lines(-3.0)`    | `Some(Out)` |
    /// | 10ms 전에 한 단계     | `Lines(1.0)`     | `None`      |
    /// | 처음                  | `Pixels(30.0)`   | `None`      |
    /// | `Pixels(30.0)` 뒤     | `Pixels(15.0)`   | `Some(In)`  |
    /// | `Pixels(30.0)` 뒤     | `Pixels(-15.0)`  | `None`(모은 거리를 버리고 -15px부터) |
    /// | 처음                  | `Lines(0.0)`     | `None`      |
    pub fn step(
        &mut self,
        delta: WheelDelta,
        now: Instant,
    ) -> Option<ZoomStep> {
        let may_step = self.last_step_at.is_none_or(|at| elapsed(at, now) >= limit::MINIMUM_STEP_INTERVAL);
        let step = match delta {
            WheelDelta::Lines(lines) => direction_of(lines).filter(|_| may_step),
            WheelDelta::Pixels(pixels) => self.gather(pixels, may_step, now),
        };
        if step.is_some() {
            self.last_step_at = Some(now);
        }
        step
    }

    /// 픽셀 이동량을 모으고, 한 단계만큼 모였고 낼 수 있으면 그 방향을 돌려주며 그만큼 덜어 낸다.
    fn gather(
        &mut self,
        pixels: f32,
        may_step: bool,
        now: Instant,
    ) -> Option<ZoomStep> {
        let mut step = None;
        // 0은 손짓의 시작·끝을 알리는 이벤트라 모은 거리와 방향을 건드리지 않는다.
        if direction_of(pixels).is_some() {
            let idle = self.last_pixel_at.is_some_and(|at| elapsed(at, now) > limit::IDLE_RESET);
            if idle || self.pixels * pixels < 0.0 {
                self.pixels = 0.0;
            }
            self.last_pixel_at = Some(now);
            self.pixels += pixels;
            if may_step && self.pixels.abs() >= limit::PIXELS_PER_STEP {
                step = direction_of(self.pixels);
                self.pixels -= limit::PIXELS_PER_STEP.copysign(self.pixels);
            }
            // 빠르게 민 거리가 쌓여 손을 뗀 뒤에도 단계가 이어지지 않게, 남는 거리는 한 단계분까지만 둔다.
            self.pixels = self.pixels.clamp(-limit::PIXELS_PER_STEP, limit::PIXELS_PER_STEP);
        }
        step
    }
}

fn elapsed(
    from: Instant,
    to: Instant,
) -> Duration {
    to.saturating_duration_since(from)
}

/// 이동량의 방향. 0(과 숫자가 아닌 값)은 방향이 없다.
fn direction_of(amount: f32) -> Option<ZoomStep> {
    if amount > 0.0 {
        Some(ZoomStep::In)
    } else if amount < 0.0 {
        Some(ZoomStep::Out)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(
        start: Instant,
        milliseconds: u64,
    ) -> Instant {
        start + Duration::from_millis(milliseconds)
    }

    #[test]
    fn test_any_non_zero_line_delta_is_one_step() {
        for (lines, expected) in [
            (0.1, Some(ZoomStep::In)),
            (3.0, Some(ZoomStep::In)),
            (-0.1, Some(ZoomStep::Out)),
            (-3.0, Some(ZoomStep::Out)),
            (0.0, None),
        ] {
            assert_eq!(WheelZoom::default().step(WheelDelta::Lines(lines), Instant::now()), expected, "{lines}");
        }
    }

    #[test]
    fn test_events_within_the_minimum_interval_are_dropped() {
        let start = Instant::now();
        let mut zoom = WheelZoom::default();
        assert_eq!(zoom.step(WheelDelta::Lines(1.0), start), Some(ZoomStep::In));
        assert_eq!(zoom.step(WheelDelta::Lines(1.0), after(start, 49)), None);
        assert_eq!(zoom.step(WheelDelta::Lines(-1.0), after(start, 49)), None);
        // 버린 이벤트는 간격을 다시 시작하지 않는다.
        assert_eq!(zoom.step(WheelDelta::Lines(1.0), after(start, 50)), Some(ZoomStep::In));
    }

    #[test]
    fn test_pixels_accumulate_into_one_step_per_forty() {
        let start = Instant::now();
        let mut zoom = WheelZoom::default();
        assert_eq!(zoom.step(WheelDelta::Pixels(15.0), start), None);
        assert_eq!(zoom.step(WheelDelta::Pixels(0.0), after(start, 10)), None);
        assert_eq!(zoom.step(WheelDelta::Pixels(15.0), after(start, 20)), None);
        assert_eq!(zoom.step(WheelDelta::Pixels(15.0), after(start, 30)), Some(ZoomStep::In));
        // 남은 5px에 35px가 더해지면 다음 단계다.
        assert_eq!(zoom.step(WheelDelta::Pixels(35.0), after(start, 100)), Some(ZoomStep::In));
    }

    #[test]
    fn test_a_huge_pixel_event_is_one_step_and_keeps_at_most_one_step_over() {
        let start = Instant::now();
        let mut zoom = WheelZoom::default();
        assert_eq!(zoom.step(WheelDelta::Pixels(-500.0), start), Some(ZoomStep::Out));
        assert_eq!(zoom.step(WheelDelta::Pixels(-0.5), after(start, 10)), None);
        assert_eq!(zoom.step(WheelDelta::Pixels(-0.5), after(start, 60)), Some(ZoomStep::Out));
        assert_eq!(zoom.step(WheelDelta::Pixels(-0.5), after(start, 120)), None);
    }

    #[test]
    fn test_a_direction_change_discards_the_gathered_pixels() {
        let start = Instant::now();
        let mut zoom = WheelZoom::default();
        assert_eq!(zoom.step(WheelDelta::Pixels(30.0), start), None);
        assert_eq!(zoom.step(WheelDelta::Pixels(-30.0), after(start, 10)), None);
        assert_eq!(zoom.step(WheelDelta::Pixels(-10.0), after(start, 20)), Some(ZoomStep::Out));
    }

    #[test]
    fn test_a_pause_discards_the_gathered_pixels() {
        let start = Instant::now();
        let mut zoom = WheelZoom::default();
        assert_eq!(zoom.step(WheelDelta::Pixels(30.0), start), None);
        assert_eq!(zoom.step(WheelDelta::Pixels(30.0), after(start, 301)), None);
        assert_eq!(zoom.step(WheelDelta::Pixels(10.0), after(start, 601)), Some(ZoomStep::In));
    }

    #[test]
    fn test_only_control_alone_makes_a_zoom_wheel() {
        assert!(is_zoom_wheel(true, false, false, false));
        for (control, shift, alt, command) in [
            (false, false, false, false),
            (false, false, false, true),
            (true, true, false, false),
            (true, false, true, false),
            (true, false, false, true),
        ] {
            assert!(!is_zoom_wheel(control, shift, alt, command), "{control} {shift} {alt} {command}");
        }
    }
}
