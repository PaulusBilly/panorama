//! A small fact stamped beside content: a source's `4K` or `5.1`, an addon that is `Built in`.
//! Square, so it never reads as something to press, and never coloured: a state with a colour
//! is a [`super::status`].
use crate::theme::{Theme, Typography, space};
use gpui::{Div, SharedString, div, prelude::*, px, relative};

/// Height of every badge; the film page's clock matches it.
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
