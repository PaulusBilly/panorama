//! A segmented control: one pill track holding a few exclusive choices, the chosen one a
//! concentric ink pill. The caller owns ids, roles, focus and clicks; this owns how it looks,
//! so every segmented control in Panorama is one height and marks its choice one way.
use crate::theme::{Theme, Typography, space};
use gpui::{Div, InteractiveElement, Styled, div, prelude::FluentBuilder, px};

/// Height of a segment; the track adds `space::XXS` around it.
pub const SEGMENT_HEIGHT: f32 = 32.0;

/// The track. Children are [`segment`]s; give it `w_full()` and the segments `flex_1()` to
/// fill a column.
pub fn track() -> Div {
    div()
        .flex()
        .flex_none()
        .rounded_full()
        .p(space::XXS)
        .bg(Theme::default().surface_strong)
}

/// One choice. Selected is `selected_solid` with `on_selected_solid` text; the rest are
/// `ink_muted`, turning `ink` on hover.
pub fn segment<E: Styled + InteractiveElement + FluentBuilder>(element: E, selected: bool) -> E {
    let theme = Theme::default();
    element
        .flex()
        .items_center()
        .justify_center()
        .h(px(SEGMENT_HEIGHT))
        .px(space::MD)
        .rounded_full()
        .label()
        .when(selected, |segment| {
            segment
                .bg(theme.selected_solid)
                .text_color(theme.on_selected_solid)
        })
        .when(!selected, |segment| {
            segment
                .text_color(theme.ink_muted)
                .hover(move |style| style.text_color(theme.ink))
        })
}
