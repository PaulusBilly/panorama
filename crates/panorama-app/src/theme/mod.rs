pub mod color;
mod component;
#[cfg(test)]
mod drift;
pub mod elevation;
mod focus;
pub mod layout;
pub mod motion;
pub mod palette;
pub mod scrim;
pub mod space;
pub mod typography;

pub use color::{hex, oklch};
pub use focus::{RING_ROOM, focus_ring, keep_focus_in_view};
use gpui::Rgba;
pub use layout::{CARD_WIDTH, Column, Place, SIDEBAR_WIDTH};
pub use motion::{DURATION_DELIBERATE, DURATION_FAST, DURATION_STANDARD, EASE_EDITORIAL};
use palette::{COBALT, COBALT_DARK, COBALT_LIGHT, GREEN, amber, cobalt_text, grey, red, white};
use std::sync::OnceLock;
pub use typography::Typography;

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    /// Page background.
    pub canvas: Rgba,
    /// Primary text, also the text colour over scrimmed artwork.
    pub ink: Rgba,
    /// Secondary text.
    pub ink_muted: Rgba,
    /// Addons panels, menus and dialogs.
    pub surface: Rgba,
    /// Skeleton bars and menu hover.
    pub surface_strong: Rgba,
    /// Hairlines between rows and regions. Decorative: too faint to be a control's only edge.
    pub rule: Rgba,
    /// The boundary that identifies a field or an unselected control (3:1 on every surface).
    pub input_border: Rgba,
    /// Failed, can't play, and destructive actions. Always paired with a label or icon.
    pub danger: Rgba,
    /// Working, reachable, ready. Always paired with a label or icon.
    pub positive: Rgba,
    /// Degraded, slow, needs attention soon. Always paired with a label or icon.
    pub caution: Rgba,
    /// Primary button fill.
    pub accent: Rgba,
    /// The accent lightened for text on surface, where the fill itself would be too dark to read.
    pub accent_text: Rgba,
    /// Primary button hover, one step lighter.
    pub accent_hover: Rgba,
    /// Primary button press, one step darker.
    pub accent_pressed: Rgba,
    /// Secondary pill, round button and sidebar hover.
    pub glass: Rgba,
    /// Glass hover.
    pub glass_hover: Rgba,
    /// Opaque start of backdrop and card scrims; dialogs dim with it at partial alpha.
    pub scrim: Rgba,
    /// Hairline around images.
    pub image_outline: Rgba,
    /// Inner focus ring.
    pub focus_inner: Rgba,
    /// Outer focus ring.
    pub focus_outer: Rgba,
    /// Row hover wash.
    pub hover: Rgba,
    /// Row press wash, between hover and selected.
    pub pressed: Rgba,
    /// Selected row wash.
    pub selected: Rgba,
    /// Fill of a selected segment, toggle or radio. Selection is ink; the accent is for actions.
    pub selected_solid: Rgba,
    /// Text and icons on `selected_solid`.
    pub on_selected_solid: Rgba,
    /// Disabled text and icons.
    pub disabled: Rgba,
    /// Drop shadows.
    pub shadow: Rgba,
    /// Block shown where artwork is missing.
    pub artwork_empty: Rgba,
    /// Player background.
    pub player_canvas: Rgba,
}

impl Default for Theme {
    fn default() -> Self {
        static THEME: OnceLock<Theme> = OnceLock::new();
        *THEME.get_or_init(|| {
            let canvas = grey(0.13, 1.0);
            Self {
                canvas,
                ink: white(1.0),
                ink_muted: white(0.62),
                surface: grey(0.2, 1.0),
                surface_strong: grey(0.27, 1.0),
                rule: white(0.14),
                input_border: white(0.38),
                danger: red(),
                positive: GREEN,
                caution: amber(),
                accent: COBALT,
                accent_text: cobalt_text(),
                accent_hover: COBALT_LIGHT,
                accent_pressed: COBALT_DARK,
                glass: white(0.18),
                glass_hover: white(0.26),
                scrim: canvas,
                image_outline: white(0.1),
                focus_inner: canvas,
                focus_outer: white(1.0),
                hover: white(0.08),
                pressed: white(0.12),
                selected: white(0.14),
                selected_solid: white(1.0),
                on_selected_solid: canvas,
                disabled: white(0.38),
                shadow: grey(0.05, 0.6),
                artwork_empty: grey(0.16, 1.0),
                player_canvas: grey(0.08, 1.0),
            }
        })
    }
}

impl Theme {
    /// Map roles onto gpui-component (primary = accent, radius 0) and set the window background.
    pub fn install(self, cx: &mut gpui::App) {
        component::install(self, cx);
    }
}
