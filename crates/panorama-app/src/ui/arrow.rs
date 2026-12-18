//! The round arrow that pages a carousel or a tab strip over artwork.
use crate::theme::palette::{grey, white};
use gpui::{StyleRefinement, Styled};

/// GPUI cannot blur what is behind an element, so the arrow is a dark frost with a light rim:
/// it holds against a white portrait and a black one. The caller sets the size.
pub fn frost<E: Styled>(element: E) -> E {
    element
        .rounded_full()
        .bg(grey(0.16, 0.72))
        .border_1()
        .border_color(white(0.22))
}

/// Hover fill for a [`frost`]ed arrow.
pub fn frost_hover(style: StyleRefinement) -> StyleRefinement {
    style.bg(grey(0.22, 0.82))
}
