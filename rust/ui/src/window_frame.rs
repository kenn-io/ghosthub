//! Where the window opens, and what is remembered about where it was.

use gpui::{Bounds, Pixels, WindowBounds, point, px, size};
use workspace::WindowFrame;

/// A saved frame smaller than this is not worth reopening at.
const MIN_WIDTH: u32 = 480;
const MIN_HEIGHT: u32 = 320;
/// How much of the window must lie on a display for the person to reach it.
const MIN_VISIBLE: f32 = 64.0;

/// The saved frame, unless it would open the window too small or off every
/// display, for example after a monitor was unplugged.
#[allow(
    clippy::cast_precision_loss,
    reason = "window coordinates are far below f32's exact integer range"
)]
pub(super) fn initial_bounds(
    saved: Option<WindowFrame>,
    displays: &[Bounds<Pixels>],
    fallback: Bounds<Pixels>,
) -> Bounds<Pixels> {
    let Some(frame) = saved else {
        return fallback;
    };
    if frame.width < MIN_WIDTH || frame.height < MIN_HEIGHT {
        return fallback;
    }
    let bounds = Bounds::new(
        point(px(frame.x as f32), px(frame.y as f32)),
        size(px(frame.width as f32), px(frame.height as f32)),
    );
    // With no display list there is nothing to check the frame against.
    let reachable = displays.is_empty()
        || displays.iter().any(|display| {
            let shared = display.intersect(&bounds);
            shared.size.width >= px(MIN_VISIBLE) && shared.size.height >= px(MIN_VISIBLE)
        });
    if reachable { bounds } else { fallback }
}

/// The frame to remember for the next launch, or `None` while the window is
/// maximized or full screen. The frame saved before then stays, so the next
/// launch opens at the size the window returns to. X11 reports a maximized or
/// full-screen window's current bounds, which cover the screen.
pub(super) fn frame_to_save(bounds: WindowBounds, fullscreen: bool) -> Option<WindowFrame> {
    match bounds {
        WindowBounds::Windowed(bounds) if !fullscreen => Some(frame_of(bounds)),
        _ => None,
    }
}

/// Where a newly opened window should appear: slightly offset from a normal
/// window, or the unmaximized fallback when the current window is maximized or
/// full screen.
pub(super) fn new_window_bounds(
    current: WindowBounds,
    fullscreen: bool,
    fallback: Bounds<Pixels>,
) -> Bounds<Pixels> {
    match current {
        WindowBounds::Windowed(mut bounds) if !fullscreen => {
            bounds.origin += point(px(32.0), px(32.0));
            bounds
        }
        _ => fallback,
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "rounded window coordinates fit i32, and sizes are clamped at zero"
)]
pub(super) fn frame_of(bounds: Bounds<Pixels>) -> WindowFrame {
    WindowFrame {
        x: f32::from(bounds.origin.x).round() as i32,
        y: f32::from(bounds.origin.y).round() as i32,
        width: f32::from(bounds.size.width).round().max(0.0) as u32,
        height: f32::from(bounds.size.height).round().max(0.0) as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    const fn frame(x: i32, y: i32, width: u32, height: u32) -> WindowFrame {
        WindowFrame {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn the_window_reopens_at_its_saved_frame() {
        let fallback = bounds(90.0, 40.0, 1100.0, 720.0);
        let displays = [bounds(0.0, 0.0, 1920.0, 1080.0)];

        assert_eq!(initial_bounds(None, &displays, fallback), fallback);
        assert_eq!(
            initial_bounds(Some(frame(200, 120, 1280, 800)), &displays, fallback),
            bounds(200.0, 120.0, 1280.0, 800.0)
        );
        // Partly off the edge is fine while enough of it can be grabbed.
        assert_eq!(
            initial_bounds(Some(frame(-1000, 40, 1280, 800)), &displays, fallback),
            bounds(-1000.0, 40.0, 1280.0, 800.0)
        );
        // On a second display.
        let two = [displays[0], bounds(1920.0, 0.0, 1920.0, 1080.0)];
        assert_eq!(
            initial_bounds(Some(frame(2400, 100, 1100, 720)), &two, fallback),
            bounds(2400.0, 100.0, 1100.0, 720.0)
        );
    }

    #[test]
    fn a_saved_frame_that_cannot_be_reached_or_used_is_ignored() {
        let fallback = bounds(90.0, 40.0, 1100.0, 720.0);
        let displays = [bounds(0.0, 0.0, 1920.0, 1080.0)];

        // The display it was on is gone.
        assert_eq!(
            initial_bounds(Some(frame(2400, 100, 1100, 720)), &displays, fallback),
            fallback
        );
        // Only a sliver is left on screen.
        assert_eq!(
            initial_bounds(Some(frame(-1270, 40, 1280, 800)), &displays, fallback),
            fallback
        );
        assert_eq!(
            initial_bounds(Some(frame(100, 100, 200, 100)), &displays, fallback),
            fallback
        );
    }

    #[test]
    fn only_the_frame_of_a_normal_window_is_saved() {
        let screen = bounds(0.0, 0.0, 1920.0, 1080.0);
        assert_eq!(
            frame_to_save(
                WindowBounds::Windowed(bounds(200.0, 120.0, 1280.0, 800.0)),
                false
            ),
            Some(frame(200, 120, 1280, 800))
        );
        assert_eq!(frame_to_save(WindowBounds::Maximized(screen), false), None);
        assert_eq!(frame_to_save(WindowBounds::Fullscreen(screen), true), None);
        // X11 calls a full-screen window windowed and gives its screen bounds.
        assert_eq!(frame_to_save(WindowBounds::Windowed(screen), true), None);
    }

    #[test]
    fn a_frame_round_trips_through_the_window_bounds() {
        let saved = frame(-12, 40, 1280, 800);
        let opened = initial_bounds(Some(saved), &[], bounds(0.0, 0.0, 1.0, 1.0));
        assert_eq!(frame_of(opened), saved);
        assert_eq!(
            frame_of(bounds(10.4, 20.6, 1100.5, 719.5)),
            frame(10, 21, 1101, 720)
        );
    }

    #[test]
    fn new_windows_keep_an_unmaximized_frame_when_opened_from_maximized_or_fullscreen() {
        let fallback = bounds(90.0, 40.0, 1100.0, 720.0);
        let screen = bounds(0.0, 0.0, 1920.0, 1080.0);
        assert_eq!(
            new_window_bounds(
                WindowBounds::Windowed(bounds(100.0, 80.0, 1000.0, 700.0)),
                false,
                fallback,
            ),
            bounds(132.0, 112.0, 1000.0, 700.0)
        );
        assert_eq!(
            new_window_bounds(WindowBounds::Maximized(screen), false, fallback),
            fallback
        );
        assert_eq!(
            new_window_bounds(WindowBounds::Fullscreen(screen), true, fallback),
            fallback
        );
        // X11 reports fullscreen windows as windowed with screen bounds.
        assert_eq!(
            new_window_bounds(WindowBounds::Windowed(screen), true, fallback),
            fallback
        );
    }
}
