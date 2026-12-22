//! The film page's Sources sheet: everything the addons offered for what Play would play, in
//! the order the user's preferences put it, to play one by hand.
use crate::{
    app::AppShell,
    button::{Button, Icon},
    party_lobby::{CloseLobby, NextControl, PreviousControl, source_rows::one_line},
    performance::Taste,
    playback::{
        selection::{SourceRef, ranked, ready, recommended},
        source_prefs::{Order, size_gb},
        torrent_ui,
        traits::Traits,
    },
    routes::film::Film,
    theme::{Place, Theme, Typography, elevation, focus_ring, motion::*, space},
    transition::Tween,
    ui::{choice_row, status},
};
use gpui::{
    Context, Div, Entity, FocusHandle, Render, ScrollStrategy, Stateful, Subscription,
    UniformListScrollHandle, WeakEntity, Window, div, prelude::*, px, uniform_list,
};
use panorama_core::addons::{StreamGroup, StreamSource, StreamState};
use std::{sync::Arc, time::Instant};

const WIDTH: f32 = 560.0;
/// Every row is this tall, so a list of hundreds draws only what shows.
const ROW: f32 = 64.0;
/// Fits "Not ready" and its dot, so the states line up.
const STATE: f32 = 88.0;

/// What the film page knows about its sources.
#[derive(Clone, Default)]
pub(crate) struct Listed {
    pub groups: Arc<Vec<StreamGroup>>,
    pub selected: Option<SourceRef>,
    /// Addons are still answering and nothing can play yet.
    pub loading: bool,
    pub taste: Taste,
}

#[derive(Clone, Debug, PartialEq)]
struct Row {
    source: SourceRef,
    /// "4K HDR · 14.2 GB".
    title: String,
    /// The addon, then the release as it names it.
    detail: String,
    state: Option<(status::Tone, &'static str)>,
}

/// The rows to show, best first, and how many the user's filters leave out.
fn rows(listed: &Listed, show_hidden: bool) -> (Vec<Row>, usize) {
    let kept = recommended(&listed.groups, &listed.taste);
    let hidden = ranked(&listed.groups).len() - kept.len();
    let mut shown = kept;
    if show_hidden && hidden > 0 {
        let mut all = listed.taste.clone();
        all.sources = crate::playback::source_prefs::SourcePrefs {
            order: all.sources.order,
            ..Default::default()
        };
        // Hidden sources follow the ones Play may pick.
        let rest: Vec<_> = recommended(&listed.groups, &all)
            .into_iter()
            .filter(|at| !shown.contains(at))
            .collect();
        shown.extend(rest);
    }
    let rows = shown
        .into_iter()
        .filter_map(|at| {
            let group = listed.groups.get(at.group)?;
            let StreamState::Ready(streams) = &group.state else {
                return None;
            };
            Some(row(at, &group.name, streams.get(at.stream)?))
        })
        .collect();
    (rows, hidden)
}

fn row(at: SourceRef, addon: &str, source: &StreamSource) -> Row {
    let video = Traits::of(source);
    let quality = match video.height {
        Some(2160) => "4K",
        Some(1440) => "1440p",
        Some(1080) => "1080p",
        Some(720) => "720p",
        Some(_) => "SD",
        None => "Unknown quality",
    };
    let mut title = quality.to_owned();
    if video.hdr == Some(true) {
        title.push_str(" HDR");
    }
    if let Some(gb) = size_gb(source) {
        title.push_str(&if gb < 1.0 {
            format!(" · {:.0} MB", gb * 1024.0)
        } else {
            format!(" · {gb:.1} GB")
        });
    }
    let torrent = torrent_ui::is_torrent(source);
    let seeders = torrent
        .then(|| {
            [&source.title, &source.description]
                .into_iter()
                .flatten()
                .find_map(|text| torrent_ui::parse_seeders(text))
        })
        .flatten()
        .map(torrent_ui::seeders_label);
    let release = [
        source.stream.behavior_hints.filename.as_ref(),
        source.title.as_ref(),
        source.description.as_ref(),
        source.name.as_ref(),
    ]
    .into_iter()
    .flatten()
    .map(|text| one_line(text))
    .find(|text| !text.is_empty());
    let detail = [Some(addon.to_owned()), seeders, release]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    let state = match (torrent, ready(source)) {
        (true, _) => Some((status::Tone::Neutral, "Torrent")),
        (false, Some(true)) => Some((status::Tone::Positive, "Ready")),
        (false, Some(false)) => Some((status::Tone::Caution, "Not ready")),
        (false, None) => None,
    };
    Row {
        source: at,
        title,
        detail,
        state,
    }
}

/// How many sources, and the order they are in.
fn summary(count: usize, order: Order) -> String {
    let sources = match count {
        1 => "1 source".to_owned(),
        count => format!("{count} sources"),
    };
    match order {
        Order::Recommended => format!("{sources}, recommended first"),
        Order::FullHd => format!("{sources}, 1080p first"),
        Order::UltraHd => format!("{sources}, 4K first"),
        Order::Smallest => format!("{sources}, smallest first"),
        Order::Addon => format!("{sources}, in your addons’ order"),
    }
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
    close: FocusHandle,
    toggle: FocusHandle,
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
            close: cx.focus_handle(),
            toggle: cx.focus_handle(),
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

    fn cycle(&self, backward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut stops = vec![&self.close];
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
        let spoken = match row.state {
            Some((_, word)) => format!("{}, {word}, {}", row.title, row.detail),
            None => format!("{}, {}", row.title, row.detail),
        };
        let base = div()
            .id(("source", index))
            .role(gpui::Role::ListBoxOption)
            .aria_label(format!("Play {spoken}"))
            .aria_selected(selected)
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
                            .label()
                            .text_color(theme.ink)
                            .truncate()
                            .child(row.title.clone()),
                    )
                    .child(
                        div()
                            .body()
                            .text_color(theme.ink_muted)
                            .truncate()
                            .child(row.detail.clone()),
                    ),
            )
            .child(div().flex_none().w(px(STATE)).children(state))
            .child(choice_row::check(selected))
    }

    fn body(&self, theme: Theme, keyboard: bool, window: &Window, cx: &mut Context<Self>) -> Div {
        let body = div().flex_1().min_h_0();
        if self.rows.is_empty() {
            let text = if self.hidden > 0 {
                "Your source settings hide every source for this film."
            } else if self.listed.loading {
                "Looking for sources…"
            } else {
                "No sources available."
            };
            return body.child(
                div()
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
                    .child(div().heading().child("Sources"))
                    .when(!self.rows.is_empty(), |head| {
                        head.child(
                            div()
                                .body()
                                .text_color(theme.ink_muted)
                                .child(summary(self.rows.len(), self.listed.taste.sources.order)),
                        )
                    }),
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
            .children(footer);
        div()
            .id("sources-sheet")
            .absolute()
            .inset_0()
            .occlude()
            .key_context("PanoramaLobby")
            .track_focus(&self.root)
            .role(gpui::Role::Dialog)
            .aria_label("Sources")
            .on_action(
                cx.listener(|sheet, _: &NextControl, window, cx| sheet.cycle(false, window, cx)),
            )
            .on_action(
                cx.listener(|sheet, _: &PreviousControl, window, cx| sheet.cycle(true, window, cx)),
            )
            .on_action(cx.listener(|sheet, _: &CloseLobby, window, cx| sheet.close(window, cx)))
            .child(
                div()
                    .id("sources-scrim")
                    .absolute()
                    .inset_0()
                    .bg(theme.scrim.opacity(elevation::DIM_SHEET))
                    .opacity(progress)
                    .on_click(cx.listener(|sheet, _, window, cx| sheet.close(window, cx))),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::source_prefs::SourcePrefs;

    fn listed(sources: SourcePrefs) -> Listed {
        Listed {
            groups: Arc::new(crate::fixtures::player_groups()),
            taste: Taste {
                sources,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn a_row_says_the_quality_size_addon_and_state() {
        let (rows, hidden) = rows(&listed(SourcePrefs::default()), false);
        assert_eq!((rows.len(), hidden), (5, 0));
        let first = &rows[0];
        assert_eq!(first.title, "4K HDR · 14.2 GB");
        assert!(first.detail.starts_with("Fixture Streams · Aftersun 2160p"));
        let remux = rows.iter().find(|row| row.title.contains("29.2")).unwrap();
        assert_eq!(remux.state, Some((status::Tone::Positive, "Ready")));
        let torrent = rows
            .iter()
            .find(|row| row.title.ends_with("· 4.2 GB"))
            .unwrap();
        assert_eq!(torrent.state, Some((status::Tone::Neutral, "Torrent")));
        assert!(torrent.detail.contains("128 seeders"));
    }

    #[test]
    fn hidden_sources_are_counted_and_come_last_when_shown() {
        let prefs = SourcePrefs {
            max_gb: 10,
            hide_torrents: true,
            ..Default::default()
        };
        let (kept, hidden) = rows(&listed(prefs), false);
        assert_eq!((kept.len(), hidden), (2, 3));
        let (all, hidden) = rows(&listed(prefs), true);
        assert_eq!((all.len(), hidden), (5, 3));
        assert_eq!(all[..2], kept[..]);
    }
}
