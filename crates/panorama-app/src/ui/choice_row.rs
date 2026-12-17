//! A row in a list of exclusive choices: a source, a track, a details provider. The chosen row
//! carries a `selected` wash and a check at its trailing edge; there is no radio circle.
//!
//! The caller owns id, role, toggled state, focus, click and keys, and sets the horizontal
//! inset so the row lines up with its list. Don't set a hover on the element: GPUI allows one,
//! and [`frame`] sets it.
use crate::theme::{Theme, Typography, space};
use gpui::{
    Div, InteractiveElement, IntoElement, ParentElement, Styled, div, prelude::FluentBuilder, px,
    svg,
};

/// Shortest row; a row with a detail line grows past it.
pub const MIN_HEIGHT: f32 = 44.0;
/// Size of the check and width of its lane.
const CHECK: f32 = 16.0;

/// The row itself. `enabled` false drops the hover and click cursor; fading what is
/// unavailable stays with the caller, which knows which parts must stay readable.
pub fn frame<E>(element: E, selected: bool, enabled: bool) -> E
where
    E: Styled + InteractiveElement + FluentBuilder,
{
    let theme = Theme::default();
    element
        .flex()
        .items_center()
        .gap(space::MD)
        .min_h(px(MIN_HEIGHT))
        .py(space::SM)
        .when(selected, |row| row.bg(theme.selected))
        .when(!selected && enabled, |row| {
            row.cursor_pointer()
                .hover(move |style| style.bg(theme.hover))
        })
        .when(!enabled, |row| row.cursor_not_allowed())
}

/// Title over an optional detail line: `label` in ink, then `body` in muted ink.
pub fn text(title: impl IntoElement, detail: Option<impl IntoElement>) -> Div {
    let theme = Theme::default();
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(space::XXS)
        .child(div().label().text_color(theme.ink).truncate().child(title))
        .when_some(detail, |column, detail| {
            column.child(div().body().text_color(theme.ink_muted).child(detail))
        })
}

/// The trailing lane: a check on the chosen row, the same empty width on the others, so
/// nothing shifts when the choice moves.
pub fn check(selected: bool) -> Div {
    div().flex_none().size(px(CHECK)).when(selected, |lane| {
        lane.child(
            svg()
                .path("check.svg")
                .size(px(CHECK))
                .text_color(Theme::default().ink),
        )
    })
}
