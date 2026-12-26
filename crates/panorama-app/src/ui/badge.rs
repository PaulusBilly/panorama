//! A small fact stamped beside content: a source's `4K` or `5.1`, an addon that is `Built in`.
//! Square, so it never reads as something to press, and never coloured: a state with a colour
//! is a [`super::status`].
use crate::theme::{
    Theme, Typography, space,
    typography::{MARK, MARK_FORMAT},
};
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

/// A source's picture or sound format. Dolby's stand as their name over the format, without an
/// edge; the rest are a [`badge`]. Plain words, never Dolby's own logo, which needs a licence.
pub fn format(name: &'static str) -> Div {
    let Some(format) = name.strip_prefix("Dolby ") else {
        return badge(name);
    };
    div()
        .flex_none()
        // As high as a badge, so the row never grows: the two lines reach just past it.
        .h(px(HEIGHT))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .text_color(Theme::default().ink_muted)
        .child(MARK.apply(div()).flex_none().child("Dolby"))
        .child(
            MARK_FORMAT
                .apply(div())
                .flex_none()
                .child(format.to_uppercase()),
        )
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
