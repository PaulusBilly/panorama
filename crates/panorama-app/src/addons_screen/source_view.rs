//! "Film details source": a radio group of Automatic plus every addon with movie metadata.
use super::{
    Addons, Slot,
    model::{error_copy, radio_step},
    widgets::{PANEL_INSET, View, panel, section},
};
use crate::a11y::Spoken;
use crate::theme::space;
use crate::theme::{Typography, focus_ring};
use crate::ui::choice_row;
use gpui::{Context, Div, KeyDownEvent, Window, div, prelude::*};
use panorama_core::addons::AddonKey;

struct Choice {
    key: Option<AddonKey>,
    name: String,
    description: String,
}

impl Addons {
    fn choice_list(&self) -> Vec<Choice> {
        let mut list = vec![Choice {
            key: None,
            name: "Automatic".into(),
            description: "Use the first addon that responds".into(),
        }];
        list.extend(self.meta.choices.iter().map(|choice| {
            Choice {
                key: Some(choice.key.clone()),
                name: choice.name.clone(),
                description: self
                    .rows
                    .iter()
                    .find(|row| row.key == choice.key)
                    .map_or_else(String::new, |row| format!("Version {}", row.version)),
            }
        }));
        list
    }

    pub(super) fn source_section(
        &mut self,
        view: View,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = view.theme;
        let choices = self.choice_list();
        let selected = choices
            .iter()
            .position(|choice| choice.key == self.meta.selected)
            .unwrap_or(0);
        let keys: Vec<Option<AddonKey>> = choices.iter().map(|choice| choice.key.clone()).collect();
        // Rows carry the inset themselves, so the chosen row's wash reaches the panel's edges.
        let mut list = panel(theme)
            .px_0()
            .id("meta-source")
            .role(gpui::Role::RadioGroup)
            .aria_label("Film details source");
        for (index, choice) in choices.into_iter().enumerate() {
            let focus = self.handle(Slot::Radio(choice.key.clone()), cx);
            let key = choice.key.clone();
            let steps = keys.clone();
            let row = focus_ring(
                choice_row::frame(
                    div()
                        .id(("meta-choice", index))
                        .role(gpui::Role::RadioButton)
                        .aria_label(choice.name.clone())
                        .aria_toggled(if index == selected {
                            gpui::accesskit::Toggled::True
                        } else {
                            gpui::accesskit::Toggled::False
                        }),
                    index == selected,
                    true,
                )
                .px(PANEL_INSET)
                .on_click(cx.listener({
                    let key = key.clone();
                    move |this, _, _, cx| this.choose_meta(key.clone(), cx)
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    let delta = match event.keystroke.key.as_str() {
                        "up" | "left" => -1,
                        "down" | "right" => 1,
                        "space" | "enter" => {
                            this.choose_meta(key.clone(), cx);
                            cx.stop_propagation();
                            return;
                        }
                        _ => return,
                    };
                    let next = radio_step(steps.len(), index, delta);
                    if let Some(next) = steps.get(next).cloned() {
                        this.handle(Slot::Radio(next.clone()), cx).focus(window, cx);
                        this.choose_meta(next, cx);
                    }
                    cx.stop_propagation();
                }))
                .child(choice_row::text(choice.name, Some(choice.description)))
                .child(choice_row::check(index == selected)),
                &focus,
                theme,
                view.active && index == selected,
                view.keyboard,
                0.0,
                window,
            );
            list = list.child(row);
        }
        let mut section = section("Film details source", None)
            .child(
                div()
                    .mt(space::MD)
                    .body()
                    .text_color(theme.ink_muted)
                    .child("Choose where Panorama looks first for synopses, credits and artwork."),
            )
            .child(list);
        if let Some(error) = &self.meta.error {
            section = section.child(
                div()
                    .id("meta-error")
                    .mt(space::SM)
                    .label()
                    .text_color(theme.danger)
                    .alerted(error_copy(error))
                    .child(error_copy(error)),
            );
        }
        section
    }
}
