use super::*;
use crate::a11y::Spoken;
use crate::theme::Place;
use crate::theme::space;
use crate::{
    film_card,
    film_display::{self, Quality},
    hero,
    router::Route,
    theme::{
        DURATION_STANDARD, EASE_EDITORIAL, Typography, focus_ring,
        scrim::{Edge, scrim},
        typography::{BODY, LABEL, PROSE, TypeStyle},
    },
    titlebar::SAFE_TOP,
    transition::bezier,
};
use gpui::{Div, Render, div, img, point, prelude::*, px, relative, svg};

/// Space above the genre, ratings and quality lines, so each sits evenly under the last.
const GENRE_GAP: gpui::Rems = space::MD;
/// Windows wider than this split the synopsis into its own column, as MUBI does.
const SPLIT_MIN: f32 = 960.0;
use crate::hero::FILM_LOGO;
use std::time::Duration;
/// Width of the left column when the synopsis is split out. At least what the action row
/// needs on one line with Continue and Start over showing (about 445).
fn info_width(view: ViewSettings) -> f32 {
    (view.column().width * 0.3).clamp(472.0, 512.0)
}
const SYNOPSIS_WIDTH: f32 = 620.0;
/// The page holds its reveal for the title logo, original title and ratings, never longer than this.
/// It never holds for sources: Play shows "Loading sources" until one is found.
const REVEAL_LIMIT: Duration = Duration::from_secs(4);
/// A text title wraps here. On wide windows it has its own row, so it never moves the synopsis.
const TITLE_WIDTH: f32 = 560.0;
use crate::ui::badge::HEIGHT as BADGE;
/// The clock glyph's disc is 20 of the icon's 24 units, so the icon is drawn this much larger.
const CLOCK_INSET: f32 = 24.0 / 20.0;

impl Film {
    fn metadata_content(
        &mut self,
        meta: &FilmDetails,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = view.theme;
        let logo = meta
            .logo
            .as_ref()
            .map(|url| self.image(url, FILM_LOGO, view, window, cx));
        // The title may show as a logo, which nothing would read.
        let mut title = div()
            .id("film-title")
            .titled(meta.name.clone(), 1)
            .max_w(px(TITLE_WIDTH));
        if let Some((Some(logo), false)) = logo.as_ref() {
            let size = logo.image.size(0);
            let ratio = (FILM_LOGO.0 / size.width.0 as f32)
                .min(FILM_LOGO.1 / size.height.0 as f32)
                .min(1.0 / window.scale_factor());
            title = title.child(
                img(logo.image.clone())
                    .w(px(size.width.0 as f32 * ratio))
                    .h(px(size.height.0 as f32 * ratio)),
            );
        } else if logo.is_none() || logo.as_ref().is_some_and(|(_, failed)| *failed) {
            title = title.child(
                crate::theme::typography::display(view.width)
                    .apply(div())
                    .line_clamp(3)
                    .child(crate::ui::film_title(&meta.name)),
            );
        }
        let quality = self
            .selected
            .as_ref()
            .and_then(|source| match &self.groups.get(source.group)?.state {
                panorama_core::addons::StreamState::Ready(streams) => streams.get(source.stream),
                _ => None,
            })
            .map(Quality::from_source)
            .unwrap_or_default();
        // Wide windows give the synopsis its own column from the middle of the page, bottom
        // aligned with the actions, under the title's row; narrow ones keep it all in one column.
        let split = view.width > SPLIT_MIN;
        let (above, inline) = if split {
            (Some(title), None)
        } else {
            (None, Some(title))
        };
        let mut column = div()
            .w_full()
            .max_w(px(640.0))
            .flex()
            .flex_col()
            .text_color(theme.ink)
            .children(inline)
            .child(hero::byline(
                meta,
                self.director_links(meta, view, window, cx),
            ))
            .when(!meta.genres.is_empty(), |column| {
                column.child(
                    BODY.apply(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_x(space::XS)
                            .children(self.links(
                                "film-genre",
                                &meta.genres,
                                Route::genre,
                                view,
                                window,
                                cx,
                            )),
                    )
                    .mt(GENRE_GAP)
                    .text_color(theme.ink_muted),
                )
            });
        let ratings = crate::ratings::shown(meta);
        if !ratings.is_empty() || self.reserve_ratings {
            column = column.child(
                crate::ui::rating::row(&ratings, theme)
                    .min_h(px(BODY.size * BODY.line_height))
                    .mt(GENRE_GAP),
            );
        }
        let mut facts = LABEL
            .apply(div())
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(space::SM)
            .gap_y(space::SM)
            .text_color(theme.ink_muted)
            .font_features(gpui::FontFeatures(Arc::new(vec![
                ("tnum".into(), 1),
                ("kern".into(), 1),
            ])));
        let mut any = false;
        for badge in quality.badges() {
            any = true;
            facts = facts.child(badge);
        }
        if let Some(runtime) = &meta.runtime {
            any = true;
            facts = facts.child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::XS)
                    .child(
                        svg()
                            .path("clock-filled.svg")
                            .size(px(BADGE * CLOCK_INSET))
                            .text_color(theme.ink_muted),
                    )
                    .id("film-runtime")
                    .spoken(film_display::runtime(runtime))
                    .child(film_display::runtime(runtime)),
            );
        }
        // The row holds its height for quality badges, so late sources never move the title.
        if any || self.sources_loading {
            column = column.child(facts.min_h(px(BADGE)).mt(GENRE_GAP));
        }
        let synopsis = meta
            .description
            .clone()
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| "No synopsis is available for this film.".into());
        let synopsis = PROSE
            .apply(div())
            .id("film-synopsis")
            .spoken(synopsis.clone())
            .text_color(theme.ink)
            .child(synopsis);
        if !split {
            column = column.child(synopsis.mt(space::LG));
            return self.finish_column(column, view, cx);
        }
        let column = self.finish_column(column, view, cx);
        div().w_full().flex().flex_col().children(above).child(
            div()
                .w_full()
                .flex()
                .items_end()
                .gap(space::X4L)
                .child(column.flex_none().w(px(info_width(view))))
                .child(synopsis.flex_1().min_w_0().max_w(px(SYNOPSIS_WIDTH))),
        )
    }
    /// The focus target of the link `id`, which outlives a render.
    pub(super) fn link_focus(
        &mut self,
        id: (&'static str, usize),
        cx: &mut Context<Self>,
    ) -> gpui::FocusHandle {
        self.links
            .entry(id)
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// `names` with commas between, each opening the page `to` gives it, for a wrapping row.
    fn links(
        &mut self,
        row: &'static str,
        names: &[String],
        to: impl Fn(&str) -> Route,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        let links = names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let (route, focus) = (to(name), self.link_focus((row, index), cx));
                let link = crate::ui::text_link((row, index), name.clone(), name.clone()).on_click(
                    cx.listener(move |film, _, window, cx| film.follow(route.clone(), window, cx)),
                );
                focus_ring(
                    link,
                    &focus,
                    view.theme,
                    view.active,
                    view.keyboard,
                    0.0,
                    window,
                )
            })
            .collect::<Vec<_>>();
        hero::listed(links.into_iter())
    }

    fn director_links(
        &mut self,
        meta: &FilmDetails,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Vec<Div>> {
        let names = crate::series_directors::names(meta)?;
        let to = |name: &str| Route::person(name, "Director");
        Some(self.links("film-director", &names, to, view, window, cx))
    }

    pub(super) fn follow(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self
            .shell
            .update(cx, |shell, cx| shell.navigate(route, window, cx));
    }

    fn finish_column(
        &mut self,
        mut column: Div,
        view: ViewSettings,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = view.theme;
        column = column.child(self.actions(view, cx).mt(space::XL));
        if self.watchlist_error {
            column = column.child(
                LABEL
                    .apply(div())
                    .id("film-watchlist-error")
                    .alerted("Could not update your Watchlist. Try again.")
                    .mt(space::MD)
                    .text_color(theme.danger)
                    .child("Could not update your Watchlist. Try again."),
            );
        }
        column
    }
    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.settings(window, cx);
        // Debug scrolls wait for the reveal: before it there is nothing below the hero.
        if view.active
            && self.revealed.is_some()
            && self.debug_step < self.args.scroll.len()
            && self.launched.elapsed().as_secs_f32() > 0.25 + 0.2 * self.debug_step as f32
        {
            let top = -f32::from(self.scroll.offset().y);
            let max = f32::from(self.scroll.max_offset().y);
            let top = (top + self.args.scroll[self.debug_step]).min(max).max(0.0);
            self.scroll.set_offset(point(px(0.0), px(-top)));
            self.debug_step += 1;
        }
        cx.notify();
    }
}
impl Render for Film {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.settings(window, cx);
        let theme = view.theme;
        let col = view.column();
        if view.active {
            self.images.update(cx, |images, _| images.begin_frame());
        }
        let (artwork, poster) = self.artwork(view, window, cx);
        let services = self.state.read(cx).services.clone();
        // The details may know the title by another id than the page was opened with.
        let (kind, id) = self
            .metadata
            .as_ref()
            .map_or((self.kind, self.id.clone()), |meta| {
                (meta.kind, meta.id.clone())
            });
        if view.active {
            crate::ratings::want_id(kind, &id, services.as_ref(), cx);
        }
        if self.revealed.is_none() {
            let logo = self.metadata.as_ref().and_then(|meta| meta.logo.clone());
            let logo_pending = logo.is_some_and(|url| {
                matches!(self.image(&url, FILM_LOGO, view, window, cx), (None, false))
            });
            let ratings_pending = crate::ratings::pending(kind, &id);
            let waiting = logo_pending || self.original_pending || ratings_pending;
            if view.active && !self.loading && (!waiting || self.launched.elapsed() >= REVEAL_LIMIT)
            {
                self.reserve_ratings = ratings_pending;
                self.revealed = Some(Instant::now());
            }
        }
        let reveal = match self.revealed {
            Some(at) if !view.reduced => bezier(
                (at.elapsed().as_secs_f32() / DURATION_STANDARD.as_secs_f32()).min(1.0),
                EASE_EDITORIAL,
            ),
            Some(_) => 1.0,
            None => 0.0,
        };
        // Leaving the page before it hosts drops the request, so going back never hosts unasked.
        if self.host_on_open && !view.active {
            self.host_on_open = false;
        }
        if self.host_on_open && self.revealed.is_some() {
            match host_on_open(
                self.selection().is_some(),
                !self.loading && !self.sources_loading,
            ) {
                HostOnOpen::Host => {
                    self.host_on_open = false;
                    cx.defer_in(window, |film, window, cx| film.watch_together(window, cx));
                }
                // No source: the page's own "no playable source" state says why.
                HostOnOpen::GiveUp => self.host_on_open = false,
                HostOnOpen::Wait => {}
            }
        }
        if self.args.open_panel == Some(crate::routes::player::panel::PanelId::Sources)
            && self.revealed.is_some()
            && self.selected.is_some()
        {
            self.args.spend(|capture| capture.open_panel = None);
            self.open_sources(window, cx);
        }
        let mut page = div()
            .relative()
            .w_full()
            .min_h(px(view.height))
            .text_color(theme.ink);
        // As on Home the still scrolls away with the page into black, at half its speed. The
        // card's still shows at once, its color first if it has to load. The scrims belong to
        // the still, so the bare color has none.
        let top = hero::scrolled(&self.scroll);
        let shift = hero::parallax(top, view.reduced);
        let bounds = (view.width, view.height);
        let services = self.state.read(cx).services.clone();
        let (kind, id) = (self.kind, self.id.clone());
        self.banner_trailer.sync(
            kind,
            &id,
            bounds,
            view.active,
            view.reduced,
            services.as_ref(),
            window,
            cx,
            |film: &mut Self| &mut film.banner_trailer,
        );
        // Under the scrims like the still.
        let trailer = self.banner_trailer.layer(bounds, 1.0, view.reduced);
        let scrims = artwork
            .as_ref()
            .map_or(0.0, |art| film_card::fade_in(art, view.reduced));
        let backdrop = div()
            .absolute()
            .left_0()
            .w_full()
            .top(px(-shift))
            .h(px(view.height))
            .when_some(self.tint, |backdrop, tint| {
                backdrop.child(div().absolute().inset_0().bg(tint))
            })
            .when_some(artwork, |backdrop, art| {
                backdrop.child(
                    div()
                        .absolute()
                        .inset_0()
                        .opacity(film_card::fade_in(&art, view.reduced))
                        .bg(theme.artwork_empty)
                        .child(hero::cover(art.image, bounds, poster, 1.0)),
                )
            })
            .children(trailer)
            .child(div().absolute().inset_0().opacity(scrims).child(scrim(
                theme,
                Edge::Top,
                relative(0.3),
                0.6,
            )));
        // The still lags the page, so it is cut off at the hero's bottom, which keeps pace with
        // the page, and fades to black there: every section below sits on black.
        let backdrop = div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .bg(theme.canvas)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px((view.height - top).max(0.0)))
                    .overflow_hidden()
                    .child(backdrop)
                    .child(div().absolute().inset_0().opacity(scrims).child(scrim(
                        theme,
                        Edge::Bottom,
                        px(view.height * 0.45),
                        1.0,
                    ))),
            );
        let metadata = self.metadata.clone();
        let mut content = div()
            .relative()
            .in_column(col)
            .min_h(px(view.height))
            // design-system: level with the hero's title on Home, below the title bar
            .pt(px(SAFE_TOP + 72.0))
            // The actions sit level with the avatar, as the back button sits level with the logo.
            .pb(px(crate::sidebar::AVATAR_INSET))
            .flex()
            .flex_col()
            .justify_end();
        if self.details_error {
            let problem = if self.is_show() {
                "Unable to load show details. Check your connection and try again."
            } else {
                "Unable to load film details. Check your connection and try again."
            };
            content = content.child(
                div()
                    .w_full()
                    .max_w(px(520.0))
                    .bg(theme.surface)
                    .px(space::XL)
                    .py(space::LG)
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(space::LG)
                    .child(
                        div()
                            .id("film-details-error")
                            .alerted(problem)
                            .body()
                            .child(problem),
                    )
                    .child(self.retry(view, cx)),
            );
        } else if let Some(meta) = metadata.as_ref().filter(|_| self.revealed.is_some()) {
            content = content.child(
                self.metadata_content(meta, view, window, cx)
                    .opacity(reveal),
            );
        } else {
            content = content.child(loading(view));
        }
        page = page.child(content);
        if self.revealed.is_some()
            && !self.details_error
            && let Some(sections) = self.credits_sections(view, window, cx)
        {
            page = page.child(sections.opacity(reveal));
        }
        if view.active {
            self.images
                .update(cx, |images, cx| images.finish_frame(window, cx));
        }
        let holding = self.revealed.is_none() && self.launched.elapsed() < REVEAL_LIMIT;
        let reasons = [
            ("holding", holding),
            ("reveal", reveal < 1.0 && !view.reduced),
            ("images", view.active && self.images.read(cx).moving()),
            ("people", self.people_rail.moving(view.reduced)),
            ("awards", self.awards_rail.moving(view.reduced)),
            ("episodes", self.episode_rail.moving(view.reduced)),
            (
                "trailer",
                view.active && self.banner_trailer.moving(view.reduced),
            ),
            ("debug", self.debug_step < self.args.scroll.len()),
        ];
        crate::debug::frames::note("film", &reasons);
        if reasons.iter().any(|(_, held)| *held) {
            cx.on_next_frame(window, |film, window, cx| film.tick(window, cx));
            window.request_animation_frame();
        } else if view.active && self.banner_trailer.playing() {
            self.trailer_pacer
                .wake(window, cx, |film: &mut Self| &mut film.trailer_pacer);
        }
        let scroller = div()
            .id("film-scroll")
            .size_full()
            .overflow_y_scroll()
            // Sideways swipes belong to the carousels; without this the page turns them
            // into vertical scrolling.
            .restrict_scroll_to_axis()
            .track_scroll(&self.scroll)
            .on_scroll(cx.listener(|_, _, window, cx| {
                cx.on_next_frame(window, |film, window, cx| film.tick(window, cx));
                // request_animation_frame panics outside render; notify schedules the frame instead.
                cx.notify();
            }))
            .child(crate::theme::keep_focus_in_view(&self.scroll, page));
        // Outside the scroller so it stays put; level with the logo, on the content's left edge.
        let back = div()
            .absolute()
            .top(px(
                crate::sidebar::LOGO_CENTER - crate::button::Size::Regular.height() * 0.5
            ))
            .left(px(col.left))
            .child(self.back(view, cx));
        div()
            .relative()
            .size_full()
            .child(backdrop)
            .child(scroller)
            .child(back)
    }
}

#[derive(Debug, PartialEq)]
enum HostOnOpen {
    Wait,
    Host,
    GiveUp,
}

/// A page opened to host waits for a playable source, and gives up once the lookups end without one.
fn host_on_open(playable: bool, settled: bool) -> HostOnOpen {
    match (playable, settled) {
        (true, _) => HostOnOpen::Host,
        (false, true) => HostOnOpen::GiveUp,
        (false, false) => HostOnOpen::Wait,
    }
}

/// The film page's skeleton, in the geometry the details arrive in: title, credits, genre,
/// ratings, quality badges, then the action row.
fn loading(view: ViewSettings) -> gpui::Stateful<Div> {
    let theme = view.theme;
    // One line of `style`, holding a bar of `width` at about the text's x-height and up.
    let line = |style: TypeStyle, width: f32, gap: gpui::Rems| {
        div()
            .mt(gap)
            .h(px(style.size * style.line_height))
            .flex()
            .items_center()
            .child(div().w(px(width)).h(relative(0.6)).bg(theme.surface_strong))
    };
    let title = crate::theme::typography::display(view.width);
    let round = || {
        div()
            .size(px(crate::button::Size::Regular.height()))
            .rounded_full()
            .bg(theme.surface_strong)
    };
    div()
        .id("film-loading")
        .announced("Loading details")
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(title.size * title.line_height))
                .w(px(TITLE_WIDTH * 0.6))
                .bg(theme.surface_strong),
        )
        .child(line(PROSE, 200.0, space::LG))
        .child(line(PROSE, 56.0, space::XS))
        .child(line(LABEL, 88.0, space::LG))
        .child(line(BODY, 200.0, GENRE_GAP))
        .child(
            div()
                .mt(space::LG)
                .flex()
                .gap(space::SM)
                .children((0..2).map(|_| div().w(px(32.0)).h(px(BADGE)).bg(theme.surface_strong))),
        )
        .child(
            div()
                .mt(space::XL)
                .flex()
                .items_center()
                .gap(space::MD)
                .child(
                    div()
                        .w(px(200.0))
                        .h(px(crate::button::Size::Regular.height()))
                        .rounded_full()
                        .bg(theme.surface_strong),
                )
                .child(round())
                .child(round()),
        )
}

#[cfg(test)]
mod host_on_open_tests {
    use super::{HostOnOpen, host_on_open};

    #[test]
    fn a_page_opened_to_host_hosts_once_a_source_is_playable_and_never_without_one() {
        assert_eq!(host_on_open(false, false), HostOnOpen::Wait);
        assert_eq!(host_on_open(true, false), HostOnOpen::Host);
        assert_eq!(host_on_open(true, true), HostOnOpen::Host);
        assert_eq!(host_on_open(false, true), HostOnOpen::GiveUp);
    }
}
