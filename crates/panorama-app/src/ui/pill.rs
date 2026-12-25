//! Filters over a grid: a row of pills to pick one of many, and the chip that names the one
//! filter in force and removes it.
use crate::theme::{Theme, Typography, space};
use gpui::{Div, SharedString, Stateful, prelude::*, px, svg};

/// Height of a pill and of the controls set level with it.
pub const HEIGHT: f32 = 32.0;

/// A choice in a row of filters. Don't set a hover on the element: GPUI allows one, and this
/// sets it.
pub fn pill(
    element: Stateful<Div>,
    label: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    let theme = Theme::default();
    element
        .flex_none()
        .h(px(HEIGHT))
        .px(space::LG)
        .flex()
        .items_center()
        .rounded_full()
        .border_1()
        .label()
        .whitespace_nowrap()
        .cursor_pointer()
        .map(|pill| {
            if selected {
                pill.bg(theme.selected_solid)
                    .border_color(theme.selected_solid)
                    .text_color(theme.on_selected_solid)
            } else {
                pill.border_color(theme.input_border)
                    .text_color(theme.ink)
                    .hover(|style| style.bg(theme.hover).border_color(theme.ink_muted))
            }
        })
        .child(label.into())
}

/// The filter in force, solid and square, with the cross that removes it. The whole chip is the
/// button.
pub fn chip(element: Stateful<Div>, label: impl Into<SharedString>) -> Stateful<Div> {
    let theme = Theme::default();
    element
        .min_w_0()
        .h(px(HEIGHT))
        .px(space::MD)
        .flex()
        .items_center()
        .gap(space::SM)
        .label()
        .bg(theme.selected_solid)
        .text_color(theme.on_selected_solid)
        .cursor_pointer()
        .hover(|style| style.opacity(0.88))
        .child(gpui::div().min_w_0().truncate().child(label.into()))
        .child(
            svg()
                .path("x.svg")
                .flex_none()
                .size(px(14.0))
                .text_color(theme.on_selected_solid),
        )
}
