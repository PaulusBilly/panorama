//! Tier 1, the raw palette: every colour Panorama can show, named by what it is.
//!
//! Only `theme/` (to build the roles on [`super::Theme`]) and the components in `ui/` (for
//! component tokens such as an arrow's frost) read it. Screens use `Theme` roles; the drift test
//! fails a screen that reaches in here.
use super::color::{hex, oklch};
use gpui::Rgba;

/// White at an opacity. Washes, rules and muted ink are white over the near-black canvas.
pub fn white(alpha: f32) -> Rgba {
    oklch(1.0, 0.0, 0.0, alpha)
}

/// Neutral grey at an OKLCH lightness: 0.08 player, 0.13 canvas, 0.16 empty artwork,
/// 0.2 surface, 0.27 strong surface, 0.05 shadow.
pub fn grey(lightness: f32, alpha: f32) -> Rgba {
    oklch(lightness, 0.0, 0.0, alpha)
}

/// Cobalt, the one accent: fill of the main action.
pub const COBALT: Rgba = hex(0x3048ff);
/// Cobalt one step lighter, for hover.
pub const COBALT_LIGHT: Rgba = hex(0x4a5fff);
/// Cobalt one step darker, for press.
pub const COBALT_DARK: Rgba = hex(0x2338e0);
/// Cobalt lifted to read as text on dark surfaces (10.6:1 on canvas).
pub fn cobalt_text() -> Rgba {
    oklch(0.8, 0.105, 274.0, 1.0)
}
/// Red for failure and destructive actions (6.6:1 on canvas).
pub fn red() -> Rgba {
    oklch(0.68, 0.145, 29.093, 1.0)
}
/// Green for working and ready (9.9:1 on canvas).
pub const GREEN: Rgba = hex(0x62c99b);
/// Amber for slow and degraded (11.4:1 on canvas).
pub fn amber() -> Rgba {
    oklch(0.82, 0.13, 80.0, 1.0)
}
