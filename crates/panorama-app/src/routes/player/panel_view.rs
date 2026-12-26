//! The shared panel surface, its pages and option rows.
use super::{
    Player,
    content::{Content, Item, Row, RowKey},
    focus::ControlId,
    measure::probe,
    panel::PanelId,
    panel_motion::{incoming, outgoing},
    panel_widgets::INSET,
    widgets::{ring, tabular},
};
use crate::a11y::Spoken;
use crate::theme::space;
use crate::ui::choice_row;
use crate::{
    button::Button,
    theme::{Theme, Typography},
};
use gpui::{
    AnyElement, Context, Div, ScrollHandle, Stateful, Window, div, linear_color_stop,
    linear_gradient, prelude::*, px,
};
use std::time::Instant;

/// The page title bar.
const HEADER: f32 = 52.0;
const COPY_QUESTION: &str =
    "It may run ahead of or behind the host. You can adjust Playback offset in Watch party.";
pub(super) const DETAIL_WIDTH: f32 = 392.0;
/// Height of a section label: caption line plus its 12 px top and 4 px bottom padding.
const LABEL_HEIGHT: f32 = 11.0 * 1.4 + 12.0 + 4.0;
/// A stuck label sits 8 px above the list's top edge, under the sticky header.
const STICK_OFFSET: f32 = -8.0;
/// One line of a row label: 14 px at 1.43 line height.
const LABEL_LINE: f32 = 14.0 * 1.43;
/// Height of the fade over the list's bottom edge while rows remain below.
const FADE: f32 = 48.0;

/// Which section label sticks and where, given each label's natural top (all in window space).
pub(super) fn sticky_label(view_top: f32, tops: &[f32]) -> Option<(usize, f32)> {
    let line = view_top + STICK_OFFSET;
    let active = tops.iter().rposition(|top| *top < line)?;
    let top = tops
        .get(active + 1)
        .map_or(line, |next| line.min(next - LABEL_HEIGHT));
    Some((active, top - view_top))
}

fn title_of(id: PanelId) -> &'static str {
    match id {
        PanelId::Subtitles => "Subtitles",
        PanelId::Audio => "Audio",
        PanelId::Sources => "Sources",
        PanelId::Settings => "Playback settings",
        PanelId::Party => "Watch party",
    }
}

impl Player {
    /// The surface with its page or pages, or `None` once closed and settled.
    pub(super) fn panel_surface(
        &mut self,
        theme: Theme,
        keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let now = Instant::now();
        let reduced = self.reduced;
        self.measures.surface.set(None);
        let displayed = self.panels.displayed()?;
        self.panel_motion
            .tick(self.measures.pages[displayed as usize].get(), now, reduced);
        let appear = self.panel_motion.appear(now, reduced);
        if self.panels.active().is_none() && appear <= 0.001 {
            self.panels.settle();
            return None;
        }
        let offset = self.panel_motion.offset(now, reduced);
        let mut surface = div()
            .id("player-panel")
            .role(gpui::Role::Dialog)
            .aria_label(title_of(displayed))
            .absolute()
            .right(px(20.0))
            .bottom(px(self.panel_motion.bottom - offset))
            .bg(theme.player_canvas)
            .text_color(theme.ink)
            .overflow_hidden()
            .opacity(appear)
            .occlude()
            .track_focus(&self.focus.panel);
        surface = surface.child(probe(&self.measures, |measures, bounds| {
            measures.surface.set(Some(bounds));
        }));
        match (
            self.panel_motion.switching(),
            self.panel_motion.pose(now, reduced),
        ) {
            (Some(switch), Some(pose)) => {
                surface = surface.w(pose.size.width).h(pose.size.height);
                if let Some(page) = self.panel_page(
                    switch.from,
                    Some(outgoing(switch.direction, pose.t)),
                    theme,
                    keyboard,
                    window,
                    cx,
                ) {
                    surface = surface.child(page);
                }
                if let Some(page) = self.panel_page(
                    displayed,
                    Some(incoming(switch.direction, pose.t)),
                    theme,
                    keyboard,
                    window,
                    cx,
                ) {
                    surface = surface.child(page);
                }
            }
            _ => {
                if let Some(page) = self.panel_page(displayed, None, theme, keyboard, window, cx) {
                    surface = surface.child(page);
                }
            }
        }
        // The hairline paints above the pages so headers and scrolled rows never cover it.
        Some(surface.child(ring(theme, 0.1).rounded_none()))
    }

    fn panel_page(
        &mut self,
        id: PanelId,
        slide: Option<(f32, f32)>,
        theme: Theme,
        keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let root = self.measures.root.get();
        let window_width = f32::from(window.viewport_size().width);
        let window_height = if root.size.height > px(0.0) {
            f32::from(root.size.height)
        } else {
            f32::from(window.viewport_size().height)
        };
        let (title, width, body, sticky): (&str, f32, AnyElement, Option<Div>) = match id {
            PanelId::Settings => (
                title_of(id),
                DETAIL_WIDTH.min(window_width - 40.0),
                self.settings_body(theme, keyboard, window, cx),
                None,
            ),
            PanelId::Party => (
                title_of(id),
                DETAIL_WIDTH.min(window_width - 40.0),
                self.party_body(theme, keyboard, window, cx),
                None,
            ),
            _ => {
                let content = self.panel_content(id, cx)?;
                let width = content.width.min(window_width - 16.0);
                let highlight = self.panels.row.filter(|_| {
                    self.panels.active() == Some(id)
                        && self.focus.panel.contains_focused(window, cx)
                });
                if id == PanelId::Subtitles {
                    let body =
                        self.subtitles_body(&content, highlight, theme, keyboard, window, cx);
                    (content.title, width, body, None)
                } else {
                    let (list, sticky) =
                        self.list_body(&content, id, highlight, theme, keyboard, cx);
                    (content.title, width, list.into_any_element(), sticky)
                }
            }
        };
        let fade = !matches!(id, PanelId::Subtitles | PanelId::Party)
            && more_below(&self.scrolls[id as usize]);
        let (x, opacity) = slide.map_or((0.0, 1.0), |(x, opacity)| (x * width, opacity));
        let detailed = matches!(id, PanelId::Settings | PanelId::Party);
        let tallest = match id {
            // Room for a few people above a guest's offset and follow controls.
            PanelId::Party => 720.0_f32,
            PanelId::Settings => 548.0,
            _ => 448.0,
        };
        // Never up over the top bar's volume and fullscreen controls on a short window.
        let room = window_height
            - self.panel_motion.bottom
            - self.top_controls_bottom(window)
            - f32::from(space::LG.to_pixels(window.rem_size()));
        let max_height = tallest.min(room);
        let page = div()
            .id(("player-panel-page", id as usize))
            .relative()
            .w(px(width))
            .max_w(px(window_width - 40.0))
            .max_h(px(max_height))
            // Tabs never resize the Subtitles page.
            .when(id == PanelId::Subtitles, |page| page.h(px(max_height)))
            .flex()
            .flex_col()
            .overflow_hidden()
            .opacity(opacity)
            .when(slide.is_some(), |page| page.absolute().top_0().left(px(x)))
            .child(probe(&self.measures, move |measures, bounds| {
                measures.pages[id as usize].set(Some(bounds.size));
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(HEADER))
                    .px(INSET)
                    .flex()
                    .items_center()
                    .bg(theme.player_canvas)
                    .when(detailed, |header| {
                        header.border_b_1().border_color(theme.ink.opacity(0.13))
                    })
                    .heading()
                    .child(div().id("title").titled(title, 1).child(title)),
            )
            .child(body)
            .when(fade, |page| {
                page.child(bottom_fade(theme).when(detailed, |fade| fade.h(px(14.))))
            });
        Some(match sticky {
            Some(overlay) => page.child(overlay),
            None => page,
        })
    }

    /// The scrolling list of the Audio and Sources panels, and its sticky section label.
    fn list_body(
        &mut self,
        content: &Content,
        id: PanelId,
        highlight: Option<usize>,
        theme: Theme,
        keyboard: bool,
        cx: &mut Context<Self>,
    ) -> (Stateful<Div>, Option<Div>) {
        let items = content.items();
        let scroll = self.scrolls[id as usize].clone();
        let mut label_tops = vec![];
        let mut list = div()
            .id(("player-panel-list", id as usize))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            .flex()
            .flex_col()
            .px_0()
            .pt(space::XS)
            .pb(space::SM);
        for (index, item) in items.iter().enumerate() {
            let element = match *item {
                Item::Label(section) => {
                    if let Some(bounds) = scroll.bounds_for_item(index) {
                        label_tops.push(f32::from(bounds.top()));
                    }
                    section_label(
                        content.sections[section].label.as_deref().unwrap_or(""),
                        theme,
                    )
                    .into_any_element()
                }
                Item::Row(flat) => match content.row(flat) {
                    Some(row) => div()
                        .child(self.option_row(row, flat, highlight == Some(flat), theme, cx))
                        .when(row.confirm, |item| {
                            item.child(self.copy_question(row.key, theme, keyboard, cx))
                        })
                        .into_any_element(),
                    None => continue,
                },
                Item::Note(section) => match &content.sections[section].note {
                    Some(note) => caption(&note.text, theme, note.danger)
                        .px(INSET)
                        .py(space::SM)
                        .into_any_element(),
                    None => continue,
                },
                Item::Empty => caption(content.empty.unwrap_or(""), theme, false)
                    .px(INSET)
                    .pb(space::SM)
                    .into_any_element(),
                Item::Error => caption(content.error.as_deref().unwrap_or(""), theme, true)
                    .px(INSET)
                    .pt(space::SM)
                    .pb(space::SM)
                    .into_any_element(),
            };
            list = list.child(div().id(index).flex_shrink_0().child(element));
        }
        let sticky = sticky_overlay(&scroll, &label_tops, content, theme);
        (list, sticky)
    }

    pub(super) fn option_row(
        &self,
        row: &Row,
        flat: usize,
        highlighted: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let ink = theme.ink;
        let clamp = |text: Div| {
            if row.multiline {
                text.line_clamp(2)
            } else {
                text.truncate()
            }
        };
        let key = row.key;
        // The reason a copy is ruled out stays readable while the rest of its row fades.
        let ruled_out = row.disabled && row.reason.is_some();
        let faded = if ruled_out { 0.5 } else { 1.0 };
        choice_row::frame(
            div()
                .id(("player-row", flat))
                .choice(row.selected)
                .aria_label(
                    std::iter::once(&row.label)
                        .chain(&row.tags)
                        .chain(&row.reason)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", "),
                )
                .when_some(row.description.clone(), |row, description| {
                    row.aria_description(description)
                })
                .unavailable(row.disabled)
                // The keyboard stays on the panel while the highlight moves.
                .when(highlighted, |row| row.aria_active_descendant())
                .relative(),
            row.selected || row.confirm,
            !row.disabled,
        )
        .px(INSET)
        .when(row.disabled && !ruled_out, |element| element.opacity(0.5))
        .when(!row.disabled, |element| {
            element.on_click(cx.listener(move |player, _, window, cx| {
                player.select_row(key, window, cx);
            }))
        })
        .child(
            div()
                .min_w_0()
                .flex_1()
                .child(label_text(&row.label, row.multiline).opacity(faded))
                .when_some(row.reason.clone(), |column, reason| {
                    column.child(
                        div()
                            .mt(space::XXS)
                            .caption()
                            .text_color(ink.opacity(0.85))
                            .child(reason),
                    )
                })
                .when_some(row.description.clone(), |column, description| {
                    column.child(clamp(
                        div()
                            .mt(space::XXS)
                            .caption()
                            .text_color(ink.opacity(0.55 * faded))
                            .child(description),
                    ))
                }),
        )
        .when(!row.tags.is_empty(), |element| {
            element.child(div().flex().flex_shrink_0().gap(space::XS).children(
                row.tags.iter().map(|tag| {
                    div()
                        .caption()
                        .font_features(tabular())
                        .px(space::SM)
                        .bg(ink.opacity(0.1))
                        .text_color(ink.opacity(0.8))
                        .child(tag.clone())
                }),
            ))
        })
        .child(choice_row::check(row.selected))
        .when(highlighted, |element| {
            element.child(div().absolute().inset_0().border_2().border_color(ink))
        })
    }
}

impl Player {
    /// Under a copy that may not line up: what that means, and the two ways on.
    fn copy_question(
        &self,
        key: RowKey,
        theme: Theme,
        keyboard: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .px(INSET)
            .pb(space::MD)
            .bg(theme.ink.opacity(0.1))
            .child(
                div()
                    .id("copy-question")
                    .announced(COPY_QUESTION)
                    .caption()
                    .text_color(theme.ink.opacity(0.85))
                    .child(COPY_QUESTION),
            )
            .child(
                div()
                    .mt(space::SM)
                    .flex()
                    .gap(space::SM)
                    .child(
                        Button::primary("copy-play", "Play this copy")
                            .compact()
                            .reduced_motion(self.reduced)
                            .focus(
                                &self.focus.panels.focus_handle(ControlId::CopyPlay, cx),
                                keyboard,
                            )
                            .on_click(cx.listener(move |player, _, window, cx| {
                                player.select_row(key, window, cx);
                            })),
                    )
                    .child(
                        Button::glass("copy-cancel", "Cancel")
                            .compact()
                            .reduced_motion(self.reduced)
                            .focus(
                                &self.focus.panels.focus_handle(ControlId::CopyCancel, cx),
                                keyboard,
                            )
                            .on_click(cx.listener(|player, _, window, cx| {
                                player.party_ui.ask = None;
                                window.focus(&player.focus.panel, cx);
                                cx.notify();
                            })),
                    ),
            )
    }
}

/// A row's label. Multiline labels break only at spaces, so a run of symbols such as an addon's
/// `★★★★★` stays whole; GPUI would otherwise wrap between any two of them. Two lines at most.
fn label_text(label: &str, multiline: bool) -> Div {
    let text = div().body();
    if !multiline {
        return text.truncate().child(label.to_owned());
    }
    text.flex()
        .flex_wrap()
        .gap_x(space::XS)
        .max_h(px(2.0 * LABEL_LINE))
        .overflow_hidden()
        .children(
            label
                .split(' ')
                .map(|word| div().max_w_full().truncate().child(word.to_owned())),
        )
}

/// Whether the list has rows hidden below its bottom edge, as of the last layout.
pub(super) fn more_below(scroll: &ScrollHandle) -> bool {
    let max = f32::from(scroll.max_offset().y);
    max - -f32::from(scroll.offset().y) > 1.0
}

/// A canvas fade over the list's bottom edge, saying the list goes on. It takes no input, so
/// rows under it stay clickable and the wheel still scrolls.
pub(super) fn bottom_fade(theme: Theme) -> Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(FADE))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(theme.player_canvas.opacity(0.0), 0.0),
            linear_color_stop(theme.player_canvas.opacity(0.92), 1.0),
        ))
}

pub(super) fn caption(text: &str, theme: Theme, danger: bool) -> Div {
    div()
        .caption()
        .text_color(if danger {
            theme.danger
        } else {
            theme.ink.opacity(0.55)
        })
        .child(crate::a11y::said(text.to_owned()))
}

fn section_label(text: &str, theme: Theme) -> Div {
    caption(text, theme, false)
        .px(INSET)
        .pt(space::MD)
        .pb(space::XS)
}

fn sticky_overlay(
    scroll: &ScrollHandle,
    tops: &[f32],
    content: &Content,
    theme: Theme,
) -> Option<Div> {
    let labelled: Vec<usize> = content
        .sections
        .iter()
        .enumerate()
        .filter(|(_, section)| section.label.is_some())
        .map(|(index, _)| index)
        .collect();
    if tops.len() != labelled.len() {
        return None;
    }
    let view_top = f32::from(scroll.bounds().top());
    let (active, y) = sticky_label(view_top, tops)?;
    let text = content.sections[labelled[active]].label.as_deref()?;
    Some(
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(HEADER + y))
            .px_0()
            .bg(theme.player_canvas)
            .child(section_label(text, theme)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_stick_only_after_scrolling_past_the_stick_line() {
        assert_eq!(sticky_label(100.0, &[104.0, 300.0]), None);
        assert_eq!(sticky_label(100.0, &[91.0, 300.0]), Some((0, -8.0)));
    }

    #[test]
    fn the_next_label_pushes_the_stuck_one_out() {
        let pushed = sticky_label(100.0, &[10.0, 110.0]).expect("stuck");
        assert_eq!(pushed.0, 0);
        assert!((pushed.1 - (110.0 - LABEL_HEIGHT - 100.0)).abs() < 1e-4);
        assert_eq!(sticky_label(100.0, &[10.0, 90.0, 400.0]), Some((1, -8.0)));
    }
}
