//! The stepper control (`PlayerStepperControl`): label, minus, editable value, plus.
use super::{
    Player,
    edit::Target,
    focus::ControlId,
    measure::probe,
    panel_widgets::note,
    widgets::{focus_theme, tabular},
};
use crate::a11y::Spoken;
use crate::theme::space;
use crate::{
    playback::subtitle_prefs::Field,
    theme::{Theme, Typography, focus_ring},
};
use gpui::{AnyElement, Div, Stateful, Window, div, prelude::*, px, svg};

impl Player {
    /// A 44 px round stepper button with the Tabler icon.
    #[allow(clippy::too_many_arguments)]
    fn stepper_button(
        &self,
        field: Field,
        direction: i32,
        disabled: bool,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let ink = theme.ink;
        let control = if direction > 0 {
            ControlId::StepUp(field)
        } else {
            ControlId::StepDown(field)
        };
        let button = div()
            .id((
                if direction > 0 {
                    "step-up"
                } else {
                    "step-down"
                },
                field as usize,
            ))
            .role(gpui::Role::Button)
            .aria_label(field.action_label(direction > 0))
            .aria_value(field.text(self.shown_prefs().get(field)))
            .unavailable(disabled)
            .flex_shrink_0()
            .size(px(44.0))
            .flex()
            .items_center()
            .justify_center()
            .when(disabled, |button| button.opacity(0.4))
            .when(!disabled, |button| {
                button
                    .cursor_pointer()
                    .hover(move |style| style.bg(ink.opacity(0.1)))
                    .on_click(cx.listener(move |player, _, window, cx| {
                        player.commit_edit(window, cx);
                        player.adjust(field, direction, cx);
                    }))
            })
            .child(
                svg()
                    .path(if direction > 0 {
                        "plus.svg"
                    } else {
                        "minus.svg"
                    })
                    .size(px(18.0))
                    .text_color(ink),
            );
        focus_ring(
            button,
            &self.focus.panels.focus_handle(control, cx),
            focus_theme(theme),
            !disabled,
            keyboard,
            0.0,
            window,
        )
    }

    /// `PlayerStepperControl`: label, then minus, an editable value and plus in a pill.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn stepper(
        &self,
        index: usize,
        field: Field,
        disabled: bool,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let ink = theme.ink;
        let value = self.shown_prefs().get(field);
        let editing = self
            .ui
            .edit
            .as_ref()
            .filter(|edit| edit.target == Target::Field(field));
        let middle: AnyElement = if let Some(edit) = editing {
            let text = div().child(edit.draft.clone());
            let shown = if edit.fresh {
                text.bg(ink.opacity(0.25)).into_any_element()
            } else {
                div()
                    .flex()
                    .items_center()
                    .child(text)
                    .child(div().w(px(1.0)).h(px(16.0)).bg(ink))
                    .into_any_element()
            };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .justify_center()
                .body()
                .font_features(tabular())
                .child(
                    div()
                        .id(("stepper-edit", index))
                        .role(gpui::Role::TextInput)
                        .aria_label(format!("Edit {}", field.label().to_lowercase()))
                        .aria_value(edit.draft.clone())
                        .track_focus(&self.focus.edit)
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(64.0))
                        .min_h(px(32.0))
                        .px(space::SM)
                        .border_1()
                        .border_color(ink.opacity(0.25))
                        .bg(theme.player_canvas)
                        .text_color(ink)
                        .child(probe(&self.measures, |measures, bounds| {
                            measures.edit.set(Some(bounds));
                        }))
                        .child(shown),
                )
                .child(div().child(field.suffix()))
                .into_any_element()
        } else if field.editable() {
            div()
                .id(("stepper-value", index))
                .role(gpui::Role::Button)
                .aria_label(format!("Edit {}", field.label().to_lowercase()))
                .aria_value(field.text(value))
                .unavailable(disabled)
                .flex_1()
                .min_w_0()
                .min_h(px(44.0))
                .flex()
                .items_center()
                .justify_center()
                .body()
                .font_features(tabular())
                .when(disabled, |value| value.opacity(0.4))
                .when(!disabled, |value| {
                    value
                        .cursor_pointer()
                        .on_click(cx.listener(move |player, _, window, cx| {
                            player.begin_edit(field, window, cx);
                        }))
                })
                .child(field.text(value))
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .justify_center()
                .body()
                .font_features(tabular())
                .when(disabled, |value| value.opacity(0.4))
                .child(field.text(value))
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(space::SM)
            .child(note(field.label(), theme, 0.55))
            .child(
                div()
                    .flex()
                    .items_center()
                    .bg(ink.opacity(0.1))
                    .child(self.stepper_button(field, -1, disabled, theme, keyboard, window, cx))
                    .child(middle)
                    .child(self.stepper_button(field, 1, disabled, theme, keyboard, window, cx)),
            )
    }
}
