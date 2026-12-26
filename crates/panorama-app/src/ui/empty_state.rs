//! What a view shows when it has nothing to list or its data failed to load: one sentence on the
//! column's leading edge, with the next action as a glass button under it.
use crate::a11y::Spoken;
use crate::theme::space;
use crate::{
    button::Button,
    theme::{Theme, Typography},
};
use gpui::{App, ClickEvent, Div, FocusHandle, Window, div, prelude::*};

pub struct EmptyState<'a> {
    /// Plain-text message.
    pub message: String,
    /// Button label, also its accessible name and element id.
    pub label: &'static str,
    /// Active palette.
    pub theme: Theme,
    /// Focus target of the button.
    pub focus: &'a FocusHandle,
    /// Whether the owning route is current.
    pub active: bool,
    /// Whether to draw keyboard focus.
    pub keyboard: bool,
}

/// The sentence alone: for a problem Panorama can't fix from a button.
pub fn notice(message: &'static str, theme: Theme) -> impl IntoElement {
    frame(theme).child(div().id("notice").announced(message).body().child(message))
}

fn frame(theme: Theme) -> Div {
    div()
        .mt(space::XXL)
        .flex()
        .flex_col()
        .items_start()
        .gap(space::MD)
        .text_color(theme.ink)
}

impl EmptyState<'_> {
    /// Render it; `on_click` runs when the button is activated.
    pub fn render(self, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Div {
        frame(self.theme)
            .child(
                div()
                    .id((self.label, 0usize))
                    .announced(self.message.clone())
                    .body()
                    .child(self.message),
            )
            .child(
                Button::glass(self.label, self.label)
                    .compact()
                    .focus(self.focus, self.keyboard)
                    .tab_stop(self.active)
                    .on_click(on_click),
            )
    }
}
