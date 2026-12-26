//! A small fact stamped beside content: a source's `4K` or `5.1`, an addon that is `Built in`.
//! Square, so it never reads as something to press, and never coloured: a state with a colour
//! is a [`super::status`].
use crate::theme::{Theme, Typography, space};
use gpui::{Div, SharedString, Svg, div, prelude::*, px, relative, svg};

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

/// The clock before a running time: one line for the ring and the hands, in the colour of a
/// badge's edge. The line is drawn at 1.35 because a curve softens at both sides, and at the
/// edge's own 1px it looks thinner than the boxes beside it.
pub fn clock() -> Svg {
    svg()
        .path("clock.svg")
        .flex_none()
        .size(px(HEIGHT))
        .text_color(Theme::default().input_border)
}
