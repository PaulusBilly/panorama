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

/// The clock before a running time, built as a badge is: a quiet ring for the edge, hands in the
/// colour of the text. A curve softens at both sides, so at the edge's own 1px and colour it looks
/// thinner and darker than the boxes beside it: the drawing's line is 1.35, and its ring 0.45
/// white against the edge's 0.38.
pub fn clock() -> Svg {
    svg()
        .path("clock.svg")
        .flex_none()
        .size(px(HEIGHT))
        .text_color(Theme::default().ink_muted)
}
