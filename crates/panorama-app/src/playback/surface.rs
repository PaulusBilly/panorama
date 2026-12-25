#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SurfaceRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Logical height above the video, left to the window controls.
pub fn top_inset(height: f32, fullscreen: bool) -> f32 {
    // macOS draws the window's title bar transparently over the content.
    if fullscreen || cfg!(target_os = "macos") {
        0.0
    } else {
        32.0_f32.min(height.max(0.0))
    }
}

pub fn physical_rect(width: f32, height: f32, scale: f32, fullscreen: bool) -> SurfaceRect {
    if !width.is_finite() || !height.is_finite() || !scale.is_finite() || scale <= 0.0 {
        return SurfaceRect::default();
    }
    // A whole number of pixels divided by the scale and multiplied back can land just above itself.
    let outward = |logical: f32| (logical.max(0.0) * scale - 0.01).ceil() as i32;
    let y = (top_inset(height, fullscreen) * scale).floor() as i32;
    SurfaceRect {
        x: 0,
        y,
        width: outward(width),
        height: outward(height).saturating_sub(y),
    }
}

/// Where a fullscreen window has to go when it no longer covers its monitor exactly. Both are in
/// physical screen pixels.
pub fn fullscreen_refit(window: SurfaceRect, monitor: SurfaceRect) -> Option<SurfaceRect> {
    (monitor.width > 0 && monitor.height > 0 && window != monitor).then_some(monitor)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn outward_rounding_titlebar_and_fullscreen_at_all_scales() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            for fullscreen in [false, true] {
                let rect = physical_rect(1024.1, 700.2, scale, fullscreen);
                let top = if fullscreen || cfg!(target_os = "macos") {
                    0.0
                } else {
                    32.0 * scale
                };
                assert_eq!(rect.y, top.floor() as i32);
                assert_eq!(rect.width, (1024.1 * scale).ceil() as i32);
                assert_eq!(rect.y + rect.height, (700.2 * scale).ceil() as i32);
                assert!(rect.width as f32 >= 1024.1 * scale);
            }
        }
        assert_eq!(physical_rect(0.0, 0.0, 1.0, false), SurfaceRect::default());
        assert_eq!(
            physical_rect(f32::NAN, 10.0, 1.0, false),
            SurfaceRect::default()
        );
    }

    #[test]
    fn a_fullscreen_surface_covers_its_monitor_to_the_pixel_at_every_scale() {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 3.0, 3.5] {
            for (width, height) in [(1920, 1080), (2560, 1440), (2736, 1824), (3840, 2160)] {
                let rect = physical_rect(width as f32 / scale, height as f32 / scale, scale, true);
                let monitor = SurfaceRect {
                    width,
                    height,
                    ..Default::default()
                };
                assert_eq!(rect, monitor, "at {scale}");
            }
        }
    }

    #[test]
    fn a_fullscreen_window_is_refitted_only_when_it_misses_its_monitor() {
        let rect = |x, y, width, height| SurfaceRect {
            x,
            y,
            width,
            height,
        };
        let monitor = rect(-2560, 0, 2560, 1440);
        assert_eq!(fullscreen_refit(monitor, monitor), None);
        // Windows scales the window by the new DPI, moves it, or leaves it at the old resolution.
        for window in [
            rect(-2560, 0, 3200, 1800),
            rect(-2400, 60, 2560, 1440),
            rect(-2560, 0, 1920, 1080),
        ] {
            assert_eq!(fullscreen_refit(window, monitor), Some(monitor));
        }
        assert_eq!(fullscreen_refit(monitor, SurfaceRect::default()), None);
    }
}
