//! The film page's Sources sheet: everything the addons offered for what Play would play, in
//! the order the user's preferences put it, to play one by hand.
mod order_menu;
mod rows;

use crate::a11y::Spoken;
use crate::{
    app::AppShell,
    button::{Button, Icon},
    party_lobby::{CloseLobby, NextControl, PreviousControl},
    performance::Taste,
    playback::selection::SourceRef,
    routes::film::Film,
    theme::{Place, Theme, Typography, elevation, focus_ring, motion::*, space},
    transition::Tween,
    ui::{badge, choice_row, status},
};
use gpui::{
    Context, Div, Entity, FocusHandle, Render, ScrollStrategy, Stateful, Subscription,
    UniformListScrollHandle, WeakEntity, Window, div, prelude::*, px, uniform_list,
};
use order_menu::OrderMenu;
use panorama_core::addons::StreamGroup;
use rows::{Row, rows, summary};
use std::{sync::Arc, time::Instant};

const WIDTH: f32 = 560.0;
/// Every row is this tall, so a list of hundreds draws only what shows.
/// Three lines and the padding `choice_row` gives them.
const ROW: f32 = 84.0;

/// What the film page knows about its sources.
#[derive(Clone, Default)]
pub(crate) struct Listed {
    pub groups: Arc<Vec<StreamGroup>>,
    pub selected: Option<SourceRef>,
    /// Addons are still answering and nothing can play yet.
    pub loading: bool,
    pub taste: Taste,
    /// They are an episode's rather than a film's.
    pub episode: bool,
}

pub struct SourceSheet {
    shell: WeakEntity<AppShell>,
    film: Entity<Film>,
    listed: Listed,
    rows: Arc<Vec<Row>>,
    hidden: usize,
    show_hidden: bool,
    /// The row the arrow keys are on.
    active: usize,
    root: FocusHandle,
    list: FocusHandle,
    refresh: FocusHandle,
    close: FocusHandle,
    toggle: FocusHandle,
    order: FocusHandle,
    /// The orders to choose from, while they show.
    menu: Option<OrderMenu>,
    /// What had focus before the sheet, to hand it back.
    back: Option<FocusHandle>,
    scroll: UniformListScrollHandle,
    presence: Tween,
    _film: Subscription,
}

impl SourceSheet {
    pub(crate) fn new(
        shell: WeakEntity<AppShell>,
        film: Entity<Film>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let back = window.focused(cx);
        let list = cx.focus_handle();
        list.focus(window, cx);
        let mut presence = Tween::fixed(0.0);
        presence.retarget(1.0, DURATION_STANDARD, Some(EASE_ENTER), Instant::now());
        let observer = cx.observe(&film, |sheet, _, cx| sheet.sync(cx));
        let mut sheet = Self {
            shell,
            film,
            listed: Listed::default(),
            rows: Arc::default(),
            hidden: 0,
            show_hidden: false,
            active: 0,
            root: cx.focus_handle().tab_stop(false),
            list,
            refresh: cx.focus_handle(),
            close: cx.focus_handle(),
            toggle: cx.focus_handle(),
            order: cx.focus_handle(),
            menu: None,
            back,
            scroll: UniformListScrollHandle::new(),
            presence,
            _film: observer,
        };
        sheet.sync(cx);
        sheet.active = sheet.selected_row().unwrap_or(0);
        sheet
            .scroll
            .scroll_to_item(sheet.active, ScrollStrategy::Center);
        sheet
    }

    /// Takes what the film page has now; addons keep answering while the sheet is open.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let listed = self.film.read(cx).listed();
        let same = !self.rows.is_empty()
            && Arc::ptr_eq(&self.listed.groups, &listed.groups)
            && self.listed.selected == listed.selected
            && self.listed.taste.sources == listed.taste.sources
            && self.listed.taste.seconds == listed.taste.seconds;
        self.listed = listed;
        if !same {
            self.arrange();
        }
        cx.notify();
    }

    fn arrange(&mut self) {
        let on = self.rows.get(self.active).map(|row| row.source);
        let (rows, hidden) = rows(&self.listed, self.show_hidden);
        // The keyboard stays on its source when a late addon's answers land above it.
        self.active = on
            .and_then(|source| rows.iter().position(|row| row.source == source))
            .unwrap_or(0);
        (self.rows, self.hidden) = (Arc::new(rows), hidden);
    }

    fn selected_row(&self) -> Option<usize> {
        let selected = self.listed.selected?;
        self.rows.iter().position(|row| row.source == selected)
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menu(window, cx);
        self.film.update(cx, |film, cx| film.refresh_sources(cx));
        cx.stop_propagation();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = self.back.take();
        let _ = self
            .shell
            .update(cx, |shell, cx| shell.close_sources(back, window, cx));
        cx.stop_propagation();
    }

    fn play(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.rows.get(index).map(|row| row.source) else {
            return;
        };
        let film = self.film.clone();
        self.close(window, cx);
        // The shell is free once this update is over.
        window.defer(cx, move |window, cx| {
            film.update(cx, |film, cx| film.play_source(source, window, cx))
        });
    }

    fn step(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let last = self.rows.len().saturating_sub(1);
        self.active = match key {
            "up" => self.active.saturating_sub(1),
            "down" => (self.active + 1).min(last),
            "home" => 0,
            "end" => last,
            "enter" | "space" => return self.play(self.active, window, cx),
            _ => return,
        };
        self.scroll.scroll_to_item(self.active, ScrollStrategy::Top);
        cx.stop_propagation();
        cx.notify();
    }

    fn cycle(&mut self, backward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menu(window, cx);
        let mut stops = vec![];
        if self.can_order() {
            stops.push(&self.order);
        }
        stops.push(&self.refresh);
        stops.push(&self.close);
        if !self.rows.is_empty() {
            stops.push(&self.list);
        }
        if self.hidden > 0 {
            stops.push(&self.toggle);
        }
        let at = stops.iter().position(|stop| stop.is_focused(window));
        let next = match at {
            Some(at) if backward => (at + stops.len() - 1) % stops.len(),
            Some(at) => (at + 1) % stops.len(),
            None => 0,
        };
        stops[next].focus(window, cx);
        cx.notify();
        cx.stop_propagation();
    }

    fn row(
        &self,
        index: usize,
        keyboard: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = Theme::default();
        let Some(row) = self.rows.get(index) else {
            return div().id(("source", index));
        };
        let selected = self.listed.selected == Some(row.source);
        let on = keyboard && index == self.active && self.list.is_focused(window);
        let state = row
            .state
            .map(|(tone, word)| status::status(tone, word).flex_none());
        let base = div()
            .id(("source", index))
            .role(gpui::Role::ListBoxOption)
            .aria_label(format!("Play {}", row.spoken()))
            .aria_selected(selected)
            // The keyboard stays on the list while the row it is on moves.
            .when(index == self.active, |row| row.aria_active_descendant())
            .w_full()
            .h(px(ROW))
            .px(space::XL)
            .when(on && !selected, |row| row.bg(theme.hover));
        choice_row::frame(base, selected, true)
            .cursor_pointer()
            .on_click(cx.listener(move |sheet, _, window, cx| sheet.play(index, window, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::XXS)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::SM)
                            .label()
                            .text_color(theme.ink)
                            .whitespace_nowrap()
                            .child(row.quality)
                            .children(row.range.map(badge::format))
                            .children(
                                row.size
                                    .clone()
                                    .map(|size| div().text_color(theme.ink_muted).child(size)),
                            )
                            .child(div().flex_1())
                            .children(state),
                    )
                    .child(
                        div()
                            .body()
                            .text_color(theme.ink)
                            .truncate()
                            .child(row.detail.clone()),
                    )
                    .children(row.extra.clone().map(|extra| {
                        div()
                            .caption()
                            .text_color(theme.ink_muted)
                            .truncate()
                            .child(extra)
                    })),
            )
            .child(choice_row::check(selected))
    }

    fn body(&self, theme: Theme, keyboard: bool, window: &Window, cx: &mut Context<Self>) -> Div {
        let body = div().flex_1().min_h_0();
        if self.rows.is_empty() {
            let text = if self.hidden > 0 {
                crate::film_display::all_hidden(self.listed.episode)
            } else if self.listed.loading {
                "Looking for sources…".to_owned()
            } else {
                crate::film_display::sources_problem(
                    &self.listed.groups,
                    false,
                    self.listed.episode,
                )
                .unwrap_or_else(|| "No sources available.".to_owned())
            };
            return body.child(
                div()
                    .id("sources-empty")
                    .announced(text.clone())
                    .px(space::XL)
                    .py(space::LG)
                    .body()
                    .text_color(theme.ink_muted)
                    .child(text),
            );
        }
        let rows = uniform_list(
            "source-rows",
            self.rows.len(),
            cx.processor(move |sheet, range: std::ops::Range<usize>, window, cx| {
                range
                    .map(|index| sheet.row(index, keyboard, window, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .size_full()
        .track_scroll(&self.scroll);
        body.child(focus_ring(
            div()
                .id("source-list")
                .role(gpui::Role::ListBox)
                .aria_label("Sources")
                .size_full()
                .on_key_down(
                    cx.listener(|sheet, event: &gpui::KeyDownEvent, window, cx| {
                        sheet.step(&event.keystroke.key, window, cx)
                    }),
                )
                .child(rows),
            &self.list,
            theme,
            true,
            false,
            0.0,
            window,
        ))
    }
}

impl Render for SourceSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, reduced, keyboard) = self
            .shell
            .upgrade()
            .map(|shell| {
                let shell = shell.read(cx);
                (shell.theme, shell.reduced_motion, shell.keyboard_navigation)
            })
            .unwrap_or((Theme::default(), false, true));
        let now = Instant::now();
        let progress = self.presence.value(now, reduced);
        if self.presence.moving(now, reduced) {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            window.request_animation_frame();
        }
        let width = f32::from(window.viewport_size().width).min(WIDTH);
        let head = div()
            .flex_none()
            .px(space::XL)
            .pt(space::LG)
            .pb(space::MD)
            .flex()
            .items_start()
            .gap(space::MD)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::XS)
                    .child(
                        div()
                            .id("sources-title")
                            .titled("Sources", 1)
                            .heading()
                            .child("Sources"),
                    )
                    .when(!self.rows.is_empty(), |head| {
                        head.child(
                            div()
                                .body()
                                .text_color(theme.ink_muted)
                                .id("sources-summary")
                                .announced(summary(self.rows.len(), &self.listed))
                                .child(summary(self.rows.len(), &self.listed)),
                        )
                    }),
            )
            .when(self.can_order(), |head| {
                head.child(self.order_button(keyboard, reduced, window, cx))
            })
            .child(
                Button::round("sources-refresh", Icon::Retry, "Refresh sources")
                    .compact()
                    .focus(&self.refresh, keyboard)
                    .on_click(cx.listener(|sheet, _, window, cx| sheet.refresh(window, cx))),
            )
            .child(
                Button::round("sources-close", Icon::Close, "Close sources")
                    .compact()
                    .focus(&self.close, keyboard)
                    .on_click(cx.listener(|sheet, _, window, cx| sheet.close(window, cx))),
            );
        let footer = (self.hidden > 0).then(|| {
            let label = match (self.show_hidden, self.hidden) {
                (true, _) => "Hide them again".to_owned(),
                (false, 1) => "Show 1 hidden source".to_owned(),
                (false, hidden) => format!("Show {hidden} hidden sources"),
            };
            div()
                .flex_none()
                .px(space::XL)
                .py(space::LG)
                .border_t_1()
                .border_color(theme.rule)
                .flex()
                .child(
                    Button::glass("sources-hidden", label)
                        .compact()
                        .focus(&self.toggle, keyboard)
                        .on_click(cx.listener(|sheet, _, _, cx| {
                            sheet.show_hidden = !sheet.show_hidden;
                            sheet.arrange();
                            cx.notify();
                        })),
                )
        });
        let shift = if reduced {
            0.0
        } else {
            24.0 * (1.0 - progress)
        };
        let panel = div()
            .id("sources-panel")
            .occlude()
            .absolute()
            .top_0()
            .bottom_0()
            .right(px(-shift))
            .w(px(width))
            // Only Windows has caption buttons on this side of the window.
            .when(!cfg!(target_os = "macos"), |panel| panel.below_titlebar())
            .flex()
            .flex_col()
            .bg(theme.surface)
            .text_color(theme.ink)
            .opacity(progress)
            .shadow(elevation::sheet_shadow(theme))
            .child(head)
            .child(self.body(theme, keyboard, window, cx))
            .children(footer)
            // While the orders show, a click elsewhere on the sheet only puts them away.
            .when(self.menu.is_some(), |panel| {
                panel.child(
                    div()
                        .id("sources-menu-scrim")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_click(cx.listener(|sheet, _, window, cx| {
                            sheet.close_menu(window, cx);
                        })),
                )
            });
        div()
            .id("sources-sheet")
            .absolute()
            .inset_0()
            .occlude()
            .key_context("PanoramaLobby")
            .track_focus(&self.root)
            .role(gpui::Role::Dialog)
            .aria_label("Sources")
            .modal()
            .on_action(
                cx.listener(|sheet, _: &NextControl, window, cx| sheet.cycle(false, window, cx)),
            )
            .on_action(
                cx.listener(|sheet, _: &PreviousControl, window, cx| sheet.cycle(true, window, cx)),
            )
            .on_action(cx.listener(|sheet, _: &CloseLobby, window, cx| {
                if !sheet.close_menu(window, cx) {
                    sheet.close(window, cx);
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .id("sources-scrim")
                    .absolute()
                    .inset_0()
                    .bg(theme.scrim.opacity(elevation::DIM_SHEET))
                    .opacity(progress)
                    .on_click(cx.listener(|sheet, _, window, cx| {
                        if !sheet.close_menu(window, cx) {
                            sheet.close(window, cx);
                        }
                    })),
            )
            .child(panel)
    }
}

impl AppShell {
    /// Opens the sheet over `film`'s page.
    pub(crate) fn open_sources(
        &mut self,
        film: Entity<Film>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shell = cx.weak_entity();
        self.sources = Some(cx.new(|cx| SourceSheet::new(shell, film, window, cx)));
        cx.notify();
    }

    fn close_sources(
        &mut self,
        back: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sources = None;
        match back {
            Some(back) => back.focus(window, cx),
            None => window.focus(&self.focus, cx),
        }
        cx.notify();
    }
}
