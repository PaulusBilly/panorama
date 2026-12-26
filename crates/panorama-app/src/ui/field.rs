//! A text field: a square box with a 1px edge around one `Input`, plus its optional label and
//! error line. Login, joining a party, addon links and keys all use it.
//!
//! The edge says the state: `input_border` at rest, `ink_muted` on hover, `ink` while focused,
//! `danger` while the value is wrong. A field shows focus for the mouse too, since typing needs
//! to know where the caret is.
use crate::a11y::Spoken;
use crate::theme::{Theme, Typography, space};
use gpui::{Div, ElementId, SharedString, Stateful, div, prelude::*, px, relative};
use gpui_component::input::Input;

/// Shortest box; one holding a button grows to fit it.
pub const MIN_HEIGHT: f32 = 44.0;
/// Height of the text line inside.
const LINE: f32 = 24.0;

/// The box. Put [`input`] in it, with an icon before it or a button after it if needed.
pub fn frame(focused: bool, error: bool) -> Div {
    let theme = Theme::default();
    let edge = if error {
        theme.danger
    } else if focused {
        theme.ink
    } else {
        theme.input_border
    };
    div()
        .flex()
        .items_center()
        .gap(space::SM)
        .w_full()
        .min_h(px(MIN_HEIGHT))
        .px(space::MD)
        .py(space::XS)
        .border_1()
        .border_color(edge)
        .when(!focused && !error, |frame| {
            frame.hover(|style| style.border_color(theme.ink_muted))
        })
}

/// The text input itself, stripped of the library's own box so [`frame`] draws the only one.
pub fn input(input: Input) -> Input {
    input
        .appearance(false)
        .bordered(false)
        .focus_bordered(false)
        .h(px(LINE))
        .p_0()
        .body()
        .line_height(relative(1.5))
        .text_color(Theme::default().ink)
}

/// A field with its name above it.
pub fn labelled(label: impl Into<SharedString>, field: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(space::XS)
        .child(
            div()
                .label()
                .text_color(Theme::default().ink_muted)
                .child(label.into()),
        )
        .child(field)
}

/// What is wrong and how to fix it, under the field. Announced as an alert.
pub fn error(id: impl Into<ElementId>, message: impl Into<SharedString>) -> Stateful<Div> {
    let message = message.into();
    div()
        .id(id)
        .mt(space::XS)
        .body()
        .text_color(Theme::default().danger)
        .alerted(message.clone())
        .child(message)
}
