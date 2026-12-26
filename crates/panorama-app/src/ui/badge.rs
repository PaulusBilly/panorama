//! A small fact stamped beside content: a source's `4K` or `5.1`, an addon that is `Built in`.
//! Square, so it never reads as something to press, and never coloured: a state with a colour
//! is a [`super::status`].
use crate::theme::{Theme, Typography, space};
use gpui::{Div, SharedString, div, prelude::*, px, relative, svg};

/// Height of every badge and of [`clock`].
pub const HEIGHT: f32 = 18.0;

pub fn badge(text: impl Into<SharedString>) -> Div {
    let theme = Theme::default();
    div()
        .flex_none()
        .h(px(HEIGHT))
        .flex()
        .items_center()
        .px(space::XS)
        .border_1()
        .border_color(theme.input_border)
        .caption()
        .line_height(relative(1.0))
        .text_color(theme.ink_muted)
        .child(text.into())
}

/// The clock before a running time, drawn as a badge is: its edge bent into a ring, with hands
/// in the colour of its text.
pub fn clock() -> Div {
    let theme = Theme::default();
    div()
        .relative()
        .flex_none()
        .size(px(HEIGHT))
        .rounded_full()
        .border_1()
        .border_color(theme.input_border)
        .child(
            svg()
                .path("clock-hands.svg")
                .absolute()
                // From the ring's outer edge, so the hands turn about its centre.
                .top(px(-1.0))
                .left(px(-1.0))
                .size(px(HEIGHT))
                .text_color(theme.ink_muted),
        )
}
