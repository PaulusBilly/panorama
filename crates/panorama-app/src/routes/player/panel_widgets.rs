//! Controls of the subtitle and settings panels: stepper, swatches, segmented control,
//! checkbox and select trigger.
use super::{
    Player,
    focus::ControlId,
    measure::probe,
    prefs_ui::{SelectId, select_items},
    widgets::focus_theme,
};
use crate::a11y::{Spoken, said, toggled};
use crate::assets::Weighted;
use crate::theme::space;
use crate::{
    playback::subtitle_prefs::{FontWeight, Rgb},
    theme::{Theme, Typography, focus_ring},
};
use gpui::{Div, Stateful, Window, div, prelude::*, px, rgb, svg};

/// Horizontal inset of everything inside a player panel: titles, rows, notes and rules.
pub(super) const INSET: gpui::Rems = space::LG;

/// The text colour presets (`textColors`).
pub(super) const SWATCHES: [(&str, Rgb); 5] = [
    ("White", [0xff, 0xff, 0xff]),
    ("Yellow", [0xff, 0xe0, 0x66]),
    ("Green", [0xa3, 0xe6, 0xa1]),
    ("Blue", [0x8d, 0xe4, 0xff]),
    ("Pink", [0xff, 0xb5, 0xd5]),
];

pub(super) fn color(value: Rgb) -> gpui::Rgba {
    rgb(u32::from(value[0]) << 16 | u32::from(value[1]) << 8 | u32::from(value[2]))
}

/// A small caption line, `type-caption` in ink at `alpha`.
pub(super) fn note(text: impl Into<gpui::SharedString>, theme: Theme, alpha: f32) -> Div {
    div()
        .caption()
        .text_color(theme.ink.opacity(alpha))
        .child(said(text))
}

impl Player {
    /// The five preset colours and the colour wheel that opens the picker.
    pub(super) fn color_controls(
        &self,
        disabled: bool,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let ink = theme.ink;
        let current = self.ui.prefs.text_color;
        let cell = |id: gpui::ElementId, label: &'static str, selected: bool| {
            div()
                .id(id)
                .aria_label(format!("Text color, {label}"))
                .relative()
                .flex_1()
                .min_w_0()
                .min_h(px(44.0))
                .flex()
                .items_center()
                .justify_center()
                .bg(ink.opacity(if selected { 0.2 } else { 0.1 }))
                .when(disabled, |cell| cell.opacity(0.4))
                .when(!disabled, |cell| {
                    cell.cursor_pointer().hover(move |style| {
                        style.bg(ink.opacity(if selected { 0.2 } else { 0.15 }))
                    })
                })
        };
        let swatches = SWATCHES.iter().enumerate().map(|(index, (label, value))| {
            let value = *value;
            let selected = current == value;
            let swatch = cell(("swatch", index).into(), label, selected)
                .choice(selected)
                .unavailable(disabled)
                .when(!disabled, |cell| {
                    cell.on_click(cx.listener(move |player, _, _, cx| {
                        player.set_color(value, cx);
                    }))
                })
                .child(
                    div()
                        .size(px(24.0))
                        .rounded_full()
                        .bg(color(value))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(selected, |dot| {
                            dot.child(
                                svg()
                                    .path("check.svg")
                                    .size(px(16.0))
                                    .text_color(theme.player_canvas),
                            )
                        }),
                );
            focus_ring(
                swatch,
                &self.focus.panels.focus_handle(ControlId::Swatch(index), cx),
                focus_theme(theme),
                !disabled,
                keyboard,
                0.0,
                window,
            )
        });
        // A colour off the presets is a custom one: the wheel holds it as a dot.
        let custom = !SWATCHES.iter().any(|(_, value)| *value == current);
        let wheel = cell(
            "choose-color".into(),
            "Custom color",
            custom || self.ui.color_open,
        )
        .role(gpui::Role::Button)
        .aria_label("Custom text color")
        .aria_expanded(self.ui.color_open)
        .unavailable(disabled)
        .when(!disabled, |cell| {
            cell.on_click(cx.listener(|player, _, window, cx| {
                if player.ui.color_open {
                    player.cancel_edit(window, cx);
                } else {
                    player.open_color(window, cx);
                }
            }))
        })
        .child(probe(&self.measures, |measures, bounds| {
            measures.color_row.set(Some(bounds));
        }))
        .child(
            div()
                .relative()
                .size(px(24.0))
                .flex()
                .items_center()
                .justify_center()
                .child(gpui::img("color-wheel.svg").absolute().inset_0())
                .when(custom, |wheel| {
                    wheel.child(
                        div()
                            .size(px(12.0))
                            .rounded_full()
                            .border_2()
                            .border_color(theme.player_canvas)
                            .bg(color(current)),
                    )
                }),
        );
        let wheel = focus_ring(
            wheel,
            &self.focus.panels.focus_handle(ControlId::CustomColor, cx),
            focus_theme(theme),
            !disabled,
            keyboard,
            0.0,
            window,
        );
        div()
            .flex()
            .flex_col()
            .gap(space::SM)
            .child(note("Text color", theme, 0.55))
            .child(div().flex().gap(space::XS).children(swatches).child(wheel))
    }

    /// The regular, medium, bold segmented control.
    pub(super) fn weight_controls(
        &self,
        disabled: bool,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let current = self.ui.prefs.font_weight;
        let items = FontWeight::ALL.iter().enumerate().map(|(index, weight)| {
            let weight = *weight;
            let selected = current == weight;
            let item = crate::ui::segmented::segment(
                div()
                    .id(("weight", index))
                    .choice(selected)
                    .unavailable(disabled)
                    .aria_label(format!("Font weight, {}", weight.name()))
                    .flex_1(),
                selected,
            )
            // design-system: each choice previews the weight it sets.
            .weight(gpui::FontWeight(weight.css()))
            .when(disabled, |item| item.opacity(0.4))
            .when(!disabled, |item| {
                item.cursor_pointer()
                    .on_click(cx.listener(move |player, _, _, cx| {
                        player.set_weight(weight, cx);
                    }))
            })
            .child(capitalised(weight.name()));
            focus_ring(
                item,
                &self
                    .focus
                    .panels
                    .focus_handle(ControlId::Weight(weight), cx),
                focus_theme(theme),
                !disabled,
                keyboard,
                0.0,
                window,
            )
        });
        div()
            .flex()
            .flex_col()
            .gap(space::SM)
            .child(note("Font weight", theme, 0.55))
            .child(crate::ui::segmented::track().w_full().children(items))
    }

    /// A setting row with a switch at its end; the whole row toggles it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn checkbox(
        &self,
        id: impl Into<gpui::ElementId>,
        control: ControlId,
        label: impl Into<gpui::SharedString>,
        checked: bool,
        disabled: bool,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        on_toggle: impl Fn(&mut Player, &mut gpui::Context<Player>) + 'static,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let ink = theme.ink;
        let label = label.into();
        let row = setting_row(id, theme)
            .role(gpui::Role::Switch)
            .aria_toggled(toggled(checked))
            .unavailable(disabled)
            .aria_label(label.clone())
            .when(disabled, |row| row.opacity(0.5))
            .when(!disabled, |row| {
                row.cursor_pointer()
                    .hover(move |style| style.bg(ink.opacity(0.05)))
                    .on_click(cx.listener(move |player, _, _, cx| on_toggle(player, cx)))
            })
            .child(div().min_w_0().flex_1().truncate().child(label))
            .child(crate::ui::switch(checked));
        focus_ring(
            row,
            &self.focus.panels.focus_handle(control, cx),
            focus_theme(theme),
            !disabled,
            keyboard,
            0.0,
            window,
        )
    }

    /// A setting row that opens a select menu: the label, then the current value and a chevron.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn select_trigger(
        &self,
        select: SelectId,
        label: &'static str,
        value: String,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let ink = theme.ink;
        let index = select.index();
        let opened = self.ui.select.filter(|open| open.id == select);
        let open = opened.is_some();
        // The keyboard stays here while the menu is open, so the choice it is on is read here.
        let on = opened.and_then(|open| {
            let (items, _) = select_items(select, &self.ui.output, &self.model.devices);
            items.get(open.highlight).map(|item| item.label.clone())
        });
        let row = setting_row(("select", index), theme)
            .role(gpui::Role::ComboBox)
            // The name on screen comes first, so it can be asked for by voice.
            .aria_label(format!("{label}, {}", select.label().to_lowercase()))
            .aria_value(on.unwrap_or_else(|| value.clone()))
            .aria_expanded(open)
            .cursor_pointer()
            .when(open, |row| row.bg(ink.opacity(0.1)))
            .when(!open, |row| {
                row.hover(move |style| style.bg(ink.opacity(0.05)))
            })
            .on_click(cx.listener(move |player, _, _, cx| player.toggle_select(select, cx)))
            .child(probe(&self.measures, move |measures, bounds| {
                measures.selects[index].set(Some(bounds));
            }))
            .child(div().flex_shrink_0().child(label))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(space::XS)
                    .text_color(ink.opacity(0.8))
                    .child(div().min_w_0().truncate().child(value))
                    .child(
                        svg()
                            .path("chevron-down.svg")
                            .size(px(14.0))
                            .flex_shrink_0()
                            .text_color(ink.opacity(0.8)),
                    ),
            );
        focus_ring(
            row,
            &self
                .focus
                .panels
                .focus_handle(ControlId::Select(select), cx),
            focus_theme(theme),
            true,
            keyboard,
            0.0,
            window,
        )
    }
}

pub(super) fn group(title: &str, theme: Theme) -> Div {
    div()
        .flex_none()
        .mx(INSET)
        .mt(space::SM)
        .border_t_1()
        .border_color(theme.ink.opacity(0.13))
        .pt(space::MD)
        .pb(space::XS)
        .child(crate::ui::section_header::group(title.to_string(), None))
}
pub(super) fn detail(text: impl Into<gpui::SharedString>, theme: Theme) -> Div {
    detail_line(said(text), theme)
}

/// The same line, read out when it appears or changes.
pub(super) fn live_detail(
    id: &'static str,
    text: impl Into<gpui::SharedString>,
    theme: Theme,
) -> Div {
    let text = text.into();
    detail_line(div().id(id).announced(text.clone()).child(text), theme)
}

fn detail_line(text: Stateful<Div>, theme: Theme) -> Div {
    div()
        .text_color(theme.ink.opacity(0.72))
        .child(text)
        .flex_none()
        .body()
        .px(INSET)
        .pb(space::SM)
}

/// The shared shape of a settings row, matching the option rows of the other panels.
pub(super) fn setting_row(id: impl Into<gpui::ElementId>, theme: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .flex()
        .items_center()
        .gap(space::MD)
        .flex_none()
        .min_h(px(40.0))
        .px(INSET)
        .body()
        .text_color(theme.ink)
}

fn capitalised(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_weight_is_shown_with_a_capital() {
        assert_eq!(super::capitalised("medium"), "Medium");
    }
}
