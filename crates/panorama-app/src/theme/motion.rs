//! Motion tokens: see "Motion" in crates/panorama-app/DESIGN.md. Three durations and three curves;
//! the other names here fold into them as views migrate.
use std::time::Duration;

/// CSS fast motion duration.
pub const DURATION_FAST: Duration = Duration::from_millis(160);
/// CSS standard motion duration.
pub const DURATION_STANDARD: Duration = Duration::from_millis(220);
/// CSS deliberate motion duration.
pub const DURATION_DELIBERATE: Duration = Duration::from_millis(320);
/// Account popup entrance.
pub const MENU_ENTER: Duration = Duration::from_millis(180);
/// Account popup exit.
pub const MENU_EXIT: Duration = Duration::from_millis(150);
/// CSS ease-in.
pub const EASE_IN: [f64; 4] = [0.42, 0.0, 1.0, 1.0];
/// CSS ease-out.
pub const EASE_OUT: [f64; 4] = [0.0, 0.0, 0.58, 1.0];
/// Account popup entrance curve; migrating to `EASE_MOVE`.
pub const EASE_MENU: [f64; 4] = EASE_MOVE;
/// Things arriving: fast start, long settle.
pub const EASE_ENTER: [f64; 4] = [0.22, 1.0, 0.36, 1.0];
/// Things leaving: slow start, gone at full speed.
pub const EASE_EXIT: [f64; 4] = [0.4, 0.0, 1.0, 1.0];
/// Things moving on screen from one place to another.
pub const EASE_MOVE: [f64; 4] = [0.2, 0.0, 0.0, 1.0];
/// Original CSS editorial Bezier control points; migrating to `EASE_ENTER`.
pub const EASE_EDITORIAL: [f64; 4] = EASE_ENTER;

/// Tailwind's default transition easing.
pub const EASE_DEFAULT: [f64; 4] = [0.4, 0.0, 0.2, 1.0];
