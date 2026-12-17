use crate::theme::space;
use crate::{
    button::Button,
    theme::{Theme, Typography},
};
use gpui::{App, ClickEvent, Div, FocusHandle, Window, div, prelude::*, px};

pub struct AlertRow<'a> {
    /// Plain-text message.
    pub message: String,
    /// Button label, also its accessible name and element id.
    pub label: &'static str,
    /// Active palette.
    pub theme: Theme,
    /// Viewport width, for the narrow stacked layout.
    pub width: f32,
    /// Focus target of the button.
    pub focus: &'a FocusHandle,
    /// Whether the owning route is current.
    pub active: bool,
    /// Whether to draw keyboard focus.
    pub keyboard: bool,
}

/// The alert row's rules and spacing, holding only a message: for a problem Panorama can't fix
/// from a button.
pub fn notice(message: &'static str, theme: Theme) -> impl IntoElement {
    frame(theme).child(
        div()
            .id("notice")
            .role(gpui::Role::Status)
            .body()
            .child(message),
    )
}

fn frame(theme: Theme) -> Div {
    div()
        .mt(space::XXL)
        .py(px(22.0))
        .border_y_1()
        .border_color(theme.rule)
}

impl AlertRow<'_> {
    /// Render the row; `on_click` runs when the button is activated.
    pub fn render(self, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Div {
        frame(self.theme)
            .flex()
            .items_center()
            .justify_between()
            .gap(space::XXL)
            .when(self.width < 700.0, |row| row.flex_col().items_start())
            .child(div().body().child(self.message))
            .child(
                Button::glass(self.label, self.label)
                    .compact()
                    .focus(self.focus, self.keyboard)
                    .tab_stop(self.active)
                    .on_click(on_click),
            )
    }
}
