//! A state in a word, marked by a coloured dot: an addon that is reachable, a friend who is
//! ready. The colour never stands alone; the word says the same thing.
use crate::theme::{Theme, Typography, space};
use gpui::{Div, Rgba, SharedString, div, prelude::*, px};

/// Diameter of the dot.
const DOT: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Not known yet, or nothing to report.
    Neutral,
    Positive,
    Caution,
    Danger,
}

impl Tone {
    fn color(self, theme: Theme) -> Rgba {
        match self {
            Tone::Neutral => theme.ink_muted,
            Tone::Positive => theme.positive,
            Tone::Caution => theme.caution,
            Tone::Danger => theme.danger,
        }
    }
}

/// The dot alone, for a marker lane whose word sits elsewhere in the row.
pub fn dot(tone: Tone) -> Div {
    div()
        .flex_none()
        .size(px(DOT))
        .rounded_full()
        .bg(tone.color(Theme::default()))
}

/// The dot and its word. A word that needs attention (`Caution`, `Danger`) is `ink`; others
/// are `ink_muted`.
pub fn status(tone: Tone, word: impl Into<SharedString>) -> Div {
    let theme = Theme::default();
    div()
        .flex()
        .items_center()
        .gap(space::SM)
        .body()
        .text_color(match tone {
            Tone::Caution | Tone::Danger => theme.ink,
            Tone::Neutral | Tone::Positive => theme.ink_muted,
        })
        .child(dot(tone))
        .child(word.into())
}
