//! One treatment per raised layer: see "Surfaces and elevation" in crates/panorama-app/DESIGN.md.
use super::Theme;
use gpui::{BoxShadow, point, px};

/// How strongly the scrim dims the page behind a dialog.
pub const DIM_DIALOG: f32 = 0.72;
/// How strongly the scrim dims the page behind a sheet, which leaves the page in view.
pub const DIM_SHEET: f32 = 0.4;

fn shadow(color: gpui::Rgba, x: f32, y: f32, blur: f32, spread: f32) -> BoxShadow {
    BoxShadow {
        inset: false,
        color: color.into(),
        offset: point(px(x), px(y)),
        blur_radius: px(blur),
        spread_radius: px(spread),
    }
}

/// Menus and popovers: a hairline ring, then a near and a far shadow. The ring stands in for a
/// border, so the edge stays sharp under the shadow.
pub fn menu_shadow(theme: Theme) -> Vec<BoxShadow> {
    let black = |alpha| gpui::Rgba {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: alpha,
    };
    vec![
        shadow(theme.rule, 0.0, 0.0, 0.0, 1.0),
        shadow(black(20.0 / 255.0), 0.0, 2.0, 6.0, 0.0),
        shadow(black(26.0 / 255.0), 0.0, 10.0, 28.0, 0.0),
    ]
}

/// Dialogs: the strongest shadow, because they are the topmost decision layer.
pub fn dialog_shadow(theme: Theme) -> Vec<BoxShadow> {
    vec![shadow(theme.shadow, 0.0, 24.0, 80.0, 0.0)]
}

/// A card's preview as it lifts off the grid: an even halo, no direction, that deepens with
/// `lift` (0 to 1) so the preview separates from the cards it covers.
pub fn preview_shadow(lift: f32) -> Vec<BoxShadow> {
    let black = gpui::Rgba {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.7 * lift,
    };
    vec![shadow(black, 0.0, 0.0, 40.0, 4.0)]
}

/// Sheets, which rise from the trailing edge: the shadow falls toward the page.
pub fn sheet_shadow(theme: Theme) -> Vec<BoxShadow> {
    vec![shadow(theme.shadow, -12.0, 0.0, 48.0, 0.0)]
}
