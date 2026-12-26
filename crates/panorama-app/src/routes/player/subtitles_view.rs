//! The Subtitles panel: language, track and appearance tabs.
use super::{
    Player,
    content::{Content, Section},
    focus::ControlId,
    panel_view::caption,
    panel_widgets::{INSET, color, live_detail, note},
    subtitles::{Tab, TimingAction, timing_line},
};
use crate::assets::Weighted;
use crate::button::Button;
use crate::theme::space;
use crate::{
    playback::{subtitle_prefs::Field, subtitle_render::Appearance},
    theme::{
        Theme, Typography,
        motion::{DURATION_STANDARD, EASE_EDITORIAL},
    },
};
use gpui::{AnyElement, Div, FontWeight, Window, div, prelude::*, px, relative};
use std::time::Instant;

/// `p-2` around the page.
/// How far a page slides per tab it travels.
const TAB_SLIDE: f32 = 16.0;

fn with_alpha(rgb: [u8; 3], alpha: f32) -> gpui::Rgba {
    let mut value = color(rgb);
    value.a = alpha.clamp(0.0, 1.0);
    value
}

/// A cue styled by the preferences: text colour, box colour, padding, rounding and type.
pub(crate) fn styled_cue(text: &str, look: &Appearance) -> Div {
    let text = gpui::SharedString::from(text.to_owned());
    let mut glyphs = div().relative().max_w_full();
    if look.outline > 0.0 {
        for i in 0..8 {
            let angle = i as f32 * std::f32::consts::FRAC_PI_4;
            glyphs = glyphs.child(
                div()
                    .absolute()
                    .w_full()
                    .left(px(angle.cos() * look.outline))
                    .top(px(angle.sin() * look.outline))
                    .text_color(with_alpha(look.outline_color, look.text.1))
                    .child(text.clone()),
            );
        }
    }
    // The subtitle box's padding is the user's preference, not a step.
    let (pad_x, pad_y) = (px(look.padding_x), px(look.padding_y));
    div()
        .max_w_full()
        .px(pad_x)
        .py(pad_y)
        // design-system: the subtitle box radius is the user's preference
        .rounded(px(look.radius))
        .bg(with_alpha(look.box_color, look.background_alpha))
        .text_color(with_alpha(look.text.0, look.text.1))
        // design-system: the viewer's own subtitle size.
        .text_size(px(look.font_px))
        .weight(FontWeight(look.weight))
        .line_height(relative(look.line_height))
        .text_center()
        .child(glyphs.child(div().relative().child(text)))
}

impl Player {
    /// One element per row, then the note: the page scrolls to a row by its index here.
    fn section_rows(
        &self,
        content: &Content,
        section: usize,
        offset: usize,
        highlight: Option<usize>,
        theme: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Vec<AnyElement> {
        let Section { rows, note, .. } = &content.sections[section];
        let mut list: Vec<AnyElement> = rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                self.option_row(
                    row,
                    offset + index,
                    highlight == Some(offset + index),
                    theme,
                    cx,
                )
                .into_any_element()
            })
            .collect();
        if let Some(text) = note {
            list.push(
                caption(&text.text, theme, false)
                    .px(INSET)
                    .py(space::MD)
                    .into_any_element(),
            );
        }
        list
    }

    fn appearance_body(
        &self,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let renderer = self.renderer();
        let limitation = renderer.limitation();
        let limited = limitation.is_some();
        let mut body = div()
            .flex()
            .flex_col()
            .gap(space::LG)
            .px(INSET)
            .pb(space::SM)
            .pt(space::XS);
        if let Some(limitation) = limitation {
            body = body.child(note(limitation.message(), theme, 0.7));
        }
        body = body.child(self.color_controls(limited, theme, keyboard, window, cx));
        for (index, field) in Field::ALL.into_iter().enumerate() {
            let disabled = limited && !field.works_when_limited();
            body = body.child(self.stepper(index, field, disabled, theme, keyboard, window, cx));
        }
        body.child(self.weight_controls(limited, theme, keyboard, window, cx))
    }

    /// Under the tracks, wherever the list is scrolled to: whether the one that shows keeps
    /// time with the film, and a button to correct it.
    fn timing_row(
        &self,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let line = self.shown_subtitle().and_then(|id| {
            let line = timing_line(
                &self.model.shown_subtitles(),
                self.shown_timing(),
                self.model.can_compare_subtitles,
                self.shown_prefs().delay,
            );
            line.map(|(text, button)| (id, gpui::SharedString::from(text), button))
        });
        // A check can end with nothing left to press: the keys go back to the panel.
        let focus = self.focus.panels.focus_handle(ControlId::Timing, cx);
        if focus.is_focused(window) && line.as_ref().is_none_or(|(.., button)| button.is_none()) {
            let (focus, panel) = (focus.clone(), self.focus.panel.clone());
            window.defer(cx, move |window, cx| {
                if focus.is_focused(window) {
                    window.focus(&panel, cx);
                }
            });
        }
        let (id, text, button) = line?;
        let button = button.map(|(label, action)| {
            Button::glass("subtitle-timing", label)
                .compact()
                .reduced_motion(self.reduced)
                .focus(&focus, keyboard)
                .on_click(cx.listener(move |player, _, _, cx| match action {
                    TimingAction::Match => player.match_timing(id, cx),
                    TimingAction::Undo => player.undo_timing(id, cx),
                    TimingAction::ResetDelay => player.reset_delay(cx),
                }))
        });
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .border_t_1()
                .border_color(theme.ink.opacity(0.13))
                .py(space::MD)
                .child(
                    live_detail("subtitle-timing-status", text, theme)
                        .flex_1()
                        .min_w_0()
                        .pb_0(),
                )
                .children(button.map(|button| div().flex_none().pr(INSET).child(button))),
        )
    }

    /// Switch tabs: the indicator glides and the new page slides in from its side.
    fn set_tab(&mut self, tab: Tab, cx: &mut gpui::Context<Self>) {
        if self.ui.subs.tab == tab {
            return;
        }
        self.ui.subs.tab = tab;
        // A highlight on the old tab's rows is no longer on screen.
        self.panels.row = None;
        self.tab_motion.retarget(
            tab.index() as f32,
            DURATION_STANDARD,
            Some(EASE_EDITORIAL),
            Instant::now(),
        );
        self.scrolls[4].set_offset(gpui::point(px(0.0), px(0.0)));
        cx.notify();
    }

    fn tab_row(
        &self,
        at: f32,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut gpui::Context<Self>,
    ) -> gpui::Stateful<Div> {
        let ink = theme.ink;
        let count = Tab::ALL.len() as f32;
        let items = Tab::ALL.iter().enumerate().map(|(index, (tab, label))| {
            let tab = *tab;
            let active = self.ui.subs.tab == tab;
            let item = div()
                .id(("subtitle-tab", index))
                .role(gpui::Role::Tab)
                .aria_selected(active)
                .aria_label(*label)
                .relative()
                .flex_1()
                .min_h(px(40.0))
                .px(space::XS)
                .flex()
                .items_center()
                .justify_center()
                .body()
                .cursor_pointer()
                .when(!active, |item| {
                    item.text_color(ink.opacity(0.55))
                        .hover(move |style| style.text_color(ink))
                })
                .on_click(cx.listener(move |player, _, _, cx| player.set_tab(tab, cx)))
                .child(*label);
            crate::theme::focus_ring(
                item,
                &self
                    .focus
                    .panels
                    .focus_handle(ControlId::SubtitleTab(tab), cx),
                super::widgets::focus_theme(theme),
                true,
                keyboard,
                0.0,
                window,
            )
        });
        // A hairline under the row, and the active tab's underline gliding along it.
        let rule = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(px(1.0))
            .bg(ink.opacity(0.1));
        let indicator = div()
            .absolute()
            .bottom_0()
            .h(px(2.0))
            .left(relative(at / count))
            .w(relative(1.0 / count))
            .bg(ink);
        div()
            .id("subtitle-tabs")
            .role(gpui::Role::TabList)
            .aria_label("Subtitles")
            .relative()
            .flex_shrink_0()
            .flex()
            .mx(INSET)
            .mb(space::MD)
            .child(rule)
            .children(items)
            .child(indicator)
    }

    /// The body under the title of the Subtitles page.
    pub(super) fn subtitles_body(
        &mut self,
        content: &Content,
        highlight: Option<usize>,
        theme: Theme,
        keyboard: bool,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let languages = content.sections[0].rows.len();
        let tab = self.ui.subs.tab;
        let at = self.tab_motion.value(Instant::now(), self.reduced);
        let body = match tab {
            Tab::Languages => self.section_rows(content, 0, 0, highlight, theme, cx),
            Tab::Variants => self.section_rows(content, 1, languages, highlight, theme, cx),
            Tab::Settings => vec![
                self.appearance_body(theme, keyboard, window, cx)
                    .into_any_element(),
            ],
        };
        let timing = (tab == Tab::Variants)
            .then(|| self.timing_row(theme, keyboard, window, cx))
            .flatten();
        // How far the page still has to travel, in tabs: it slides in from that side and fades.
        let away = at - tab.index() as f32;
        let scroll = self.scrolls[4].clone();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px_0()
            .child(self.tab_row(at, theme, keyboard, window, cx))
            .child(
                div()
                    .id("subtitle-page")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .pb(space::SM)
                    .children(body.into_iter().map(|item| {
                        div()
                            .relative()
                            .left(px(away * TAB_SLIDE))
                            .opacity(1.0 - away.abs().min(1.0))
                            .child(item)
                    })),
            )
            .children(timing)
            .into_any_element()
    }
}
