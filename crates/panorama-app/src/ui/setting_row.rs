//! One setting: what it is and what it does on the left, its control on the right.
//!
//! Title is `label`, the description `body` in muted ink, and rows part with a rule. A narrow
//! column stacks the control under the text.
use crate::a11y::Spoken;
use crate::theme::{Theme, Typography, space};
use gpui::{
    AnyElement, App, IntoElement, ParentElement, RenderOnce, SharedString, Window, div, prelude::*,
};

#[derive(IntoElement)]
pub struct SettingRow {
    title: SharedString,
    description: SharedString,
    control: AnyElement,
    stacked: bool,
}

impl SettingRow {
    /// A row with an empty description shows the title alone.
    pub fn new(
        title: impl Into<SharedString>,
        description: impl Into<SharedString>,
        control: impl IntoElement,
    ) -> Self {
        Self {
            title: title.into(),
            description: description.into(),
            control: control.into_any_element(),
            stacked: false,
        }
    }

    /// Put the control under the text, for columns too narrow to share a line.
    pub fn stacked(mut self, stacked: bool) -> Self {
        self.stacked = stacked;
        self
    }
}

impl RenderOnce for SettingRow {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let theme = Theme::default();
        let stacked = self.stacked && !self.description.is_empty();
        let description = self.description;
        div()
            .flex()
            .when(stacked, |row| row.flex_col())
            .when(!stacked, |row| row.items_center())
            .justify_between()
            .gap(if stacked { space::MD } else { space::XL })
            .py(space::LG)
            .border_b_1()
            .border_color(theme.rule)
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::XS)
                    .child(
                        div()
                            .id(SharedString::from(format!("{}, title", self.title)))
                            .spoken(self.title.clone())
                            .label()
                            .text_color(theme.ink)
                            .child(self.title.clone()),
                    )
                    .when(!description.is_empty(), |text| {
                        text.child(
                            div()
                                .id(SharedString::from(format!("{}, description", self.title)))
                                .spoken(description.clone())
                                .body()
                                .text_color(theme.ink_muted)
                                .child(description),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(space::SM)
                    .child(self.control),
            )
    }
}
