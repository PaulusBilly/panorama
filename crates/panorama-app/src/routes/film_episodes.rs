//! A show's seasons and episodes, the first section under its hero.
use super::{
    credits::{heading, rail},
    *,
};
use crate::a11y::Spoken;
use crate::theme::Place;
use crate::theme::space;
use crate::{
    button::{Button, Icon},
    film_display::Primary,
    hero, tab_strip,
    theme::{
        Theme, Typography, focus_ring,
        scrim::{Edge, scrim},
    },
};
use crate::{
    theme::{DURATION_STANDARD, EASE_EDITORIAL},
    transition::bezier,
};
use gpui::{Animation, AnimationExt, Div, div, prelude::*, px, relative, svg};
use panorama_core::{
    addons::{Airing, Episode, next_after, today},
    stremio::{EpisodePointer, ResumePoint, Standing},
};
use std::{collections::HashSet, ops::Range};

/// A season past this many episodes is split, since one rail cannot hold a long anime.
const TAB_LIMIT: usize = 100;
/// Height over width: the still, then the copy overlapping its lower edge.
const CARD_RATIO: f32 = 0.74;
/// How dark the shade under the words gets at the bottom edge.
const SHADE: f32 = 0.7;
/// Room for the copy at its longest, so every card's eyebrow sits at the same height.
const COPY_HEIGHT: f32 = 120.0;
/// The watched check, and the area around it that takes the click.
const CHECK: f32 = 24.0;
const CHECK_HIT: f32 = 40.0;
/// Kept beside the seasons for "Mark season unwatched" at its widest.
const SEASON_ACTION: f32 = 200.0;

/// One stop on the strip: a season, or a stretch of a long one.
#[derive(Debug, PartialEq)]
pub(super) struct Tab {
    pub label: String,
    pub range: Range<usize>,
}

pub(super) fn tabs(episodes: &[Episode]) -> Vec<Tab> {
    let seasons = episodes.chunk_by(|a, b| a.season == b.season).count();
    let mut tabs = vec![];
    let mut start = 0;
    for season in episodes.chunk_by(|a, b| a.season == b.season) {
        let name = match season[0].season {
            0 => "Specials".to_owned(),
            number => format!("Season {number}"),
        };
        if season.len() <= TAB_LIMIT {
            tabs.push(Tab {
                label: name,
                range: start..start + season.len(),
            });
        } else {
            for (index, part) in season.chunks(TAB_LIMIT).enumerate() {
                let (first, last) = (part[0].number, part[part.len() - 1].number);
                let from = start + index * TAB_LIMIT;
                tabs.push(Tab {
                    label: if seasons > 1 {
                        format!("S{} {first}-{last}", season[0].season)
                    } else {
                        format!("{first}-{last}")
                    },
                    range: from..from + part.len(),
                });
            }
        }
        start += season.len();
    }
    tabs
}

/// What Play does on a show's page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Target<'a> {
    Play(&'a Episode),
    /// Everything out so far is watched.
    CaughtUp,
    /// Nothing is out yet.
    ComingSoon,
    /// The show lists no episodes.
    Nothing,
}

/// The episode the account stands at, whether it was left there or finished up to it. Without
/// one, the episode after the last watched, else the first that is out.
pub(super) fn target<'a>(
    episodes: &'a [Episode],
    pointer: Option<&EpisodePointer>,
    watched: &HashSet<String>,
    today: &str,
) -> Target<'a> {
    let airing = Airing::on(episodes, today);
    let after = |id: &str| next_after(episodes, id, today).map_or(Target::CaughtUp, Target::Play);
    let at = pointer.and_then(|pointer| {
        let episode = episodes.iter().find(|ep| ep.id == pointer.video_id)?;
        Some((episode, pointer.standing))
    });
    // Finishing a special moves the account to the first regular episode, however far into the
    // show the viewer is.
    let sent_back = |episode: &Episode| {
        let mut regular = episodes.iter().filter(|ep| ep.season != 0);
        regular.next().is_some_and(|first| first.id == episode.id)
            && regular.any(|ep| watched.contains(&ep.id))
            && (episodes.iter()).any(|ep| ep.season == 0 && watched.contains(&ep.id))
    };
    // The last special being over says nothing about the regular episodes.
    let specials_over =
        |episode: &Episode, found: Target<'a>| episode.season == 0 && found == Target::CaughtUp;
    match at {
        Some((episode, Standing::InProgress)) => return Target::Play(episode),
        Some((episode, Standing::Next)) if !sent_back(episode) => {
            return if airing.aired(episode) {
                Target::Play(episode)
            } else {
                Target::CaughtUp
            };
        }
        Some((episode, Standing::Ended)) => {
            let found = after(&episode.id);
            if !specials_over(episode, found) {
                return found;
            }
        }
        // The last one out was finished; what came since may have been marked by hand.
        Some((episode, Standing::Cleared)) if watched.contains(&episode.id) => {
            let mut found = after(&episode.id);
            while let Target::Play(next) = found
                && watched.contains(&next.id)
            {
                found = after(&next.id);
            }
            if !specials_over(episode, found) {
                return found;
            }
        }
        Some((episode, Standing::Cleared))
            if airing.aired(episode) && !watched.contains(&episode.id) =>
        {
            return Target::Play(episode);
        }
        _ => {}
    }
    let last = episodes
        .iter()
        .rfind(|ep| ep.season != 0 && watched.contains(&ep.id));
    if let Some(last) = last {
        return after(&last.id);
    }
    let regular = episodes
        .iter()
        .find(|ep| ep.season != 0 && airing.aired(ep));
    match regular.or_else(|| episodes.iter().find(|ep| airing.aired(ep))) {
        Some(first) => Target::Play(first),
        None if episodes.is_empty() => Target::Nothing,
        None => Target::ComingSoon,
    }
}

/// Whether the row starts afresh on the tab Play moved to. A season picked by hand stays.
fn follows_play(picked: Option<usize>, from: Option<usize>, to: Option<usize>) -> bool {
    picked.is_none() && from != to
}

/// What a watched toggle marks.
enum Mark {
    Episode(String),
    Season(u32),
}

/// The name an episode goes by on buttons.
pub(super) fn code(episode: &Episode) -> String {
    format!("S{} E{}", episode.season, episode.number)
}

impl Film {
    /// Replace the episodes; the rest of the page keeps reading them from here, so a render
    /// does not copy thousands of them.
    pub(super) fn set_episodes(&mut self, mut episodes: Vec<Episode>) {
        if let Some(tmdb) = &self.tmdb_episodes {
            panorama_core::tmdb::enrich(&mut episodes, tmdb, &today());
        }
        let picked = self.tab.and_then(|tab| self.tabs.get(tab));
        let picked = picked.map(|tab| tab.label.clone());
        self.tabs = tabs(&episodes);
        self.episodes = Arc::new(episodes);
        self.tab_focus.truncate(self.tabs.len());
        // The season picked by hand can have moved, or be gone.
        let tab = picked.and_then(|label| self.tabs.iter().position(|tab| tab.label == label));
        if self.tab.is_some() && tab.is_none() {
            self.leave_tab();
        }
        self.tab = tab;
    }

    /// The strip follows Play again, over a row that starts afresh.
    fn leave_tab(&mut self) {
        self.tab = None;
        self.arrived = None;
        self.episode_rail.reset();
    }

    /// Back from the player, the strip follows Play over a season picked before it.
    pub(crate) fn follow_play(&mut self, cx: &mut Context<Self>) {
        if self.tab.is_some() {
            self.leave_tab();
            cx.notify();
        }
    }

    /// The tab `id` is under.
    fn tab_of(&self, id: Option<&str>) -> Option<usize> {
        let index = self
            .episodes
            .iter()
            .position(|ep| Some(ep.id.as_str()) == id)?;
        self.tabs.iter().position(|tab| tab.range.contains(&index))
    }

    pub(super) fn is_show(&self) -> bool {
        matches!(self.kind, Kind::Series | Kind::Anime)
    }

    /// Why a show has no episodes, once its details are in or have failed.
    pub(super) fn missing_episodes(&self) -> Option<&'static str> {
        if !self.is_show() || self.loading || !self.episodes.is_empty() {
            return None;
        }
        Some(if self.details_failed {
            "Couldn't load this show's episodes. Check your connection and try again."
        } else {
            "Your addons don't list any episodes for this show yet."
        })
    }

    /// Where `id` was left: the account's position when it is this episode's, else the one this
    /// computer kept from before another episode was opened.
    pub(super) fn resume_of(&self, id: &str) -> Option<ResumePoint> {
        let account = self.resume.as_ref().filter(|point| match &point.video_id {
            Some(at) => at == id,
            None => !self.is_show(),
        });
        let local = || (!self.watched.contains(id)).then(|| self.resumes.get(id))?;
        account.cloned().or_else(local)
    }

    pub(super) fn target_episode(&self) -> Option<&Episode> {
        let id = self.target.as_deref()?;
        self.episodes.iter().find(|ep| ep.id == id)
    }

    /// Whether the title plays by its own id. An addon's own kinds hold films and shows alike,
    /// and only the episodes tell them apart.
    fn plays_whole(&self) -> bool {
        matches!(self.kind, Kind::Library | Kind::Other) && self.episodes.is_empty()
    }

    /// Choose what Play plays, and look up its sources if that changed.
    pub(super) fn sync_target(&mut self, cx: &mut Context<Self>) {
        if self.kind == Kind::Movie || self.loading {
            return;
        }
        let episodes = self.episodes.clone();
        let (next, rest) = match target(&episodes, self.pointer.as_ref(), &self.watched, &today()) {
            Target::Play(episode) => (Some(episode.id.clone()), None),
            Target::CaughtUp => (None, Some(Primary::CaughtUp)),
            Target::ComingSoon => (None, Some(Primary::ComingSoon)),
            Target::Nothing => (self.plays_whole().then(|| self.id.clone()), None),
        };
        self.rest = rest;
        if next == self.target {
            self.sources_loading = self.sources_loading && next.is_some();
            return;
        }
        if follows_play(
            self.tab,
            self.tab_of(self.target.as_deref()),
            self.tab_of(next.as_deref()),
        ) {
            self.leave_tab();
        }
        self.target = next;
        if self.target.is_some() {
            self.load_sources(false, cx);
        } else {
            self.sources_loading = false;
            self.sources_error = false;
            self.sources_seen = None;
            self.groups = Arc::default();
            self.reading = Default::default();
            self.selected = None;
            self.playable = 0;
        }
    }

    /// Mark an episode or a whole season watched or not, here at once and then on the account,
    /// whose answer settles what Play plays.
    fn mark(&mut self, what: Mark, watched: bool, cx: &mut Context<Self>) {
        let Some(meta) = self.metadata.as_ref() else {
            return;
        };
        let show = panorama_core::stremio::FilmMeta {
            id: meta.id.clone(),
            kind: meta.kind,
            name: meta.name.clone(),
            poster: meta.poster.clone(),
        };
        let episodes = self.episodes.clone();
        let today = today();
        let airing = Airing::on(&episodes, &today);
        let ids: Vec<String> = episodes
            .iter()
            .filter(|ep| match &what {
                Mark::Episode(id) => ep.id == *id,
                Mark::Season(season) => ep.season == *season,
            })
            .filter(|ep| !watched || airing.aired(ep))
            .map(|ep| ep.id.clone())
            .collect();
        for id in &ids {
            if watched {
                self.watched.insert(id.clone());
                self.resumes.forget(id);
            } else {
                self.watched.remove(id);
            }
        }
        cx.notify();
        let services = self.state.read(cx).services.clone();
        let Some(services) = services.filter(|services| services.session.is_some()) else {
            self.sync_target(cx);
            return;
        };
        let writer = services.clone();
        let show_id = self.id.clone();
        // On the runtime, so leaving the page drops no mark, and in the order they were asked.
        let job = services.mark_writes.spawn(&services.runtime, async move {
            let Some(session) = &writer.session else {
                return true;
            };
            let session = session.lock().await;
            let marked = match what {
                Mark::Episode(id) => {
                    session.mark_episode_watched(&show, &episodes, &id, watched, &today)
                }
                Mark::Season(season) => {
                    session.mark_season_watched(&show, &episodes, season, watched, &today)
                }
            }
            .is_ok();
            drop(session);
            if watched {
                let writer = writer.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    writer.forget_marked(&show_id, &ids, marked);
                })
                .await;
            }
            marked
        });
        cx.spawn(async move |entity, cx| {
            if !job.await.unwrap_or(false) {
                let _ = entity.update(cx, |film, cx| film.load_watched(cx));
            }
        })
        .detach();
    }

    /// Read which episodes are watched, then settle what Play plays.
    pub(super) fn load_watched(&mut self, cx: &mut Context<Self>) {
        if self.kind == Kind::Movie {
            return;
        }
        let session = self
            .state
            .read(cx)
            .services
            .clone()
            .and_then(|services| Some((services.session.clone()?, services)));
        if let Some((_, services)) = &session {
            self.resumes = services.episode_resumes(&self.id);
        }
        let Some((session, services)) = session else {
            if self.args.fixtures {
                self.watched = crate::fixtures::watched(&self.episodes);
            }
            self.sync_target(cx);
            return;
        };
        let id = self.id.clone();
        let episodes = self.episodes.clone();
        let mut job = Job(services
            .runtime
            .spawn(async move { session.lock().await.watched_episodes(&id, &episodes) }));
        self.watched_task = Some(cx.spawn(async move |entity, cx| {
            let watched = (&mut job.0).await.unwrap_or_default();
            let _ = entity.update(cx, |film, cx| {
                film.watched = watched;
                film.sync_target(cx);
                cx.notify();
            });
        }));
    }

    /// Clicking an episode plays it; only Play's own episode has its sources ready.
    fn play_episode(&mut self, episode: Episode, window: &mut Window, cx: &mut Context<Self>) {
        let playing_target = self.target.as_ref() == Some(&episode.id);
        if !matches!(self.account, Account::SignedIn(_))
            || (playing_target && self.selected.is_some())
        {
            return self.primary_action(window, cx);
        }
        let Some(mut film) = self.metadata.clone() else {
            return;
        };
        film.episodes = (*self.episodes).clone();
        let resume = self.resume_of(&episode.id);
        let play = crate::party_prompt::Play::Launch {
            film: Box::new(film),
            video_id: episode.id,
            resume,
        };
        let _ = self
            .shell
            .update(cx, |shell, cx| shell.play_or_ask(play, window, cx));
    }

    pub(super) fn episodes_section(
        &mut self,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if self.tabs.is_empty() {
            return None;
        }
        let theme = view.theme;
        let col = view.column();
        let episodes = self.episodes.clone();
        let target_index = self
            .target
            .as_ref()
            .and_then(|id| episodes.iter().position(|ep| ep.id == *id));
        // Caught up, the strip rests on the season just finished.
        let resting = target_index.or_else(|| {
            let watched = |ep: &Episode| ep.season != 0 && self.watched.contains(&ep.id);
            (self.rest == Some(Primary::CaughtUp))
                .then(|| episodes.iter().rposition(watched))
                .flatten()
        });
        let selected = self.tab.unwrap_or_else(|| {
            resting
                .and_then(|index| self.tabs.iter().position(|tab| tab.range.contains(&index)))
                .unwrap_or(0)
        });
        let range = self.tabs.get(selected)?.range.clone();
        self.tab_focus
            .resize_with(self.tabs.len(), || cx.focus_handle());
        self.episode_focus
            .resize_with(range.len(), || cx.focus_handle());
        self.watched_focus
            .resize_with(range.len(), || cx.focus_handle());
        // As wide as a Home card, so a show's episodes read at the same size as the films.
        let grid = crate::home_layout::Grid::fit(view.column());
        let (tile, pitch) = (grid.width, grid.pitch());
        self.episode_rail.settle(pitch, view.reduced);
        let focused = self.episode_focus[..range.len()]
            .iter()
            .zip(&self.watched_focus)
            .position(|(card, check)| card.is_focused(window) || check.is_focused(window));
        let arrived = target_index
            .filter(|index| range.contains(index) && self.tab.is_none())
            .map(|index| index - range.start)
            .filter(|_| f32::from(self.episode_rail.scroll.max_offset().x) > 0.0);
        if let Some(index) = focused {
            self.episode_rail.follow(index, pitch);
        } else if let Some(index) = arrived.filter(|_| self.arrived != self.target) {
            self.arrived.clone_from(&self.target);
            self.episode_rail.follow(index, pitch);
        }
        let today = today();
        let airing = Airing::on(&episodes, &today);
        let mark_season = self.mark_season(&episodes[range.clone()], &airing, view, cx);
        let position = self.episode_rail.position();
        let cards = episodes[range]
            .iter()
            .enumerate()
            .map(|(index, episode)| {
                let x = col.left + index as f32 * pitch - position;
                let near = x + tile > 0.0 && x < view.width;
                self.episode_tile(
                    episode,
                    index,
                    tile,
                    near,
                    !airing.aired(episode),
                    view,
                    window,
                    cx,
                )
                .flex_shrink_0()
                .into_any_element()
            })
            .collect();
        let strip = (self.tabs.len() > 1).then(|| {
            let labels = self.tabs.iter().enumerate().map(|(index, tab)| {
                tab_strip::tab(
                    ("film-season", index),
                    index,
                    &tab.label,
                    index == selected,
                    &self.season_slide,
                    &self.tab_focus[index],
                    view,
                    window,
                )
                .on_click(cx.listener(move |film, _, _, cx| film.pick_tab(index, cx)))
            });
            tab_strip::strip(
                "film-seasons",
                "Seasons",
                if mark_season.is_some() {
                    col.width - SEASON_ACTION
                } else {
                    col.width
                },
                view,
                &self.season_slide,
                window,
                labels,
            )
        });
        Some(
            div()
                .flex()
                .flex_col()
                .child(match strip {
                    Some(strip) => div()
                        .at_column(col)
                        .w(px(col.width))
                        .mb(space::LG)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(strip)
                        .children(mark_season),
                    None => heading("Episodes", theme)
                        .in_column(col)
                        .children(mark_season),
                })
                .child({
                    let row = rail(
                        "film-episodes",
                        cards,
                        grid.gap,
                        false,
                        // The words are part of the card, so the arrows centre on all of it.
                        Some(card_height(tile)),
                        &self.episode_rail,
                        view,
                        |film| &mut film.episode_rail,
                        cx,
                    );
                    // A season picked by hand fades its episodes in.
                    if self.tab.is_some() && !view.reduced {
                        row.with_animation(
                            ("film-season", selected),
                            Animation::new(DURATION_STANDARD)
                                .with_easing(|t| bezier(t, EASE_EDITORIAL)),
                            |row, t| row.opacity(t),
                        )
                        .into_any_element()
                    } else {
                        row.into_any_element()
                    }
                }),
        )
    }

    fn pick_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        self.tab = Some(index);
        self.episode_rail.reset();
        cx.notify();
    }

    /// Marks the season `shown` belongs to watched, or not once all of it is. A long season's
    /// tab shows a stretch of it, but the button is for the season.
    fn mark_season(
        &self,
        shown: &[Episode],
        airing: &Airing,
        view: ViewSettings,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        let season = shown.first()?.season;
        let mut out = self
            .episodes
            .iter()
            .filter(|ep| ep.season == season && airing.aired(ep))
            .peekable();
        if !matches!(self.account, Account::SignedIn(_)) || out.peek().is_none() {
            return None;
        }
        let watched = out.all(|ep| self.watched.contains(&ep.id));
        let (what, name) = match season {
            0 => ("specials", "specials".to_owned()),
            number => ("season", format!("season {number}")),
        };
        let action = if watched { "unwatched" } else { "watched" };
        Some(
            Button::glass("film-season-watched", format!("Mark {what} {action}"))
                .compact()
                .aria_label(format!("Mark {name} {action}"))
                .focus(&self.season_watched, view.keyboard)
                .tab_stop(view.active)
                .on_click(
                    cx.listener(move |film, _, _, cx| {
                        film.mark(Mark::Season(season), !watched, cx)
                    }),
                ),
        )
    }

    /// The check in a card's corner: there on a watched episode, and offered on any other while
    /// the pointer or keyboard is on its card.
    fn watched_toggle(
        &self,
        episode: &Episode,
        index: usize,
        group: gpui::SharedString,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let theme = view.theme;
        let focus = self.watched_focus.get(index)?;
        let watched = self.watched.contains(&episode.id);
        let on_card = view.keyboard
            && (focus.is_focused(window) || self.episode_focus.get(index)?.is_focused(window));
        let id = episode.id.clone();
        let action = if watched { "unwatched" } else { "watched" };
        let inset = (CHECK_HIT - CHECK) / 2.0;
        Some(
            focus_ring(
                div()
                    .id(("film-episode-watched", index))
                    .size(px(CHECK_HIT))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .role(gpui::Role::Button)
                    .aria_label(format!("Mark {} {action}", code(episode)))
                    .on_click(cx.listener(move |film, _, _, cx| {
                        // The card underneath plays when clicked.
                        cx.stop_propagation();
                        film.mark(Mark::Episode(id.clone()), !watched, cx);
                    })),
                focus,
                theme,
                view.active,
                view.keyboard,
                CHECK_HIT / 2.0,
                window,
            )
            .absolute()
            .top(px(10.0 - inset))
            .right(px(10.0 - inset))
            .child(
                div()
                    .size(px(CHECK))
                    .rounded_full()
                    .bg(theme.scrim.opacity(0.6))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(!watched, |check| {
                        check.border_1().border_color(theme.ink.opacity(0.6)).when(
                            !on_card,
                            |check| {
                                check
                                    .opacity(0.0)
                                    .group_hover(group, |style| style.opacity(1.0))
                            },
                        )
                    })
                    .child(
                        svg()
                            .path(Icon::Check.path())
                            .size(px(14.0))
                            .text_color(theme.ink.opacity(if watched { 1.0 } else { 0.6 })),
                    ),
            ),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn episode_tile(
        &self,
        episode: &Episode,
        index: usize,
        width: f32,
        near: bool,
        unaired: bool,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = view.theme;
        let height = card_height(width);
        let backdrop = self.stills().find(|(_, poster)| !poster);
        let image = episode
            .thumbnail
            .as_ref()
            .or(backdrop.map(|(url, _)| url))
            .filter(|_| near)
            .and_then(|url| self.fading(url, (width, height), view, window, cx));
        let resume = self
            .resume_of(&episode.id)
            .filter(|point| point.duration_secs > 0.0);
        let group: gpui::SharedString = format!("film-episode-{index}").into();
        let mut card = div()
            .relative()
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .bg(theme.surface);
        if let Some(image) = image {
            let fade = crate::film_card::fade_in(&image, view.reduced);
            card = card.child(hero::cover(image.image, (width, height), false, 1.0).opacity(fade));
        }
        // The still is baked soft toward the bottom; this shade only lifts the words off it.
        let card = card
            .child(scrim(theme, Edge::Bottom, relative(0.62), SHADE))
            // Pointing at an aired episode lifts its still a little.
            .when(!unaired, |card| {
                card.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(theme.ink.opacity(0.06))
                        .opacity(0.0)
                        .group_hover(group.clone(), |style| style.opacity(1.0)),
                )
            })
            .child(self.episode_copy(
                episode,
                unaired,
                resume.as_ref(),
                height - COPY_HEIGHT,
                theme,
            ))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .border_1()
                    .border_color(theme.image_outline),
            );
        let mut tile = div()
            .relative()
            .group(group.clone())
            .w(px(width))
            .h(px(height))
            .when(unaired, |tile| tile.opacity(0.5))
            .child(card);
        if unaired {
            tile = tile.child(
                div()
                    .id(("film-episode-unaired", index))
                    .spoken(format!(
                        "{}, {}, {}",
                        code(episode),
                        episode.title,
                        airs(episode)
                    ))
                    .absolute()
                    .inset_0(),
            );
        }
        if !unaired && let Some(focus) = self.episode_focus.get(index) {
            let playing = episode.clone();
            tile = tile.child(
                focus_ring(
                    div()
                        .id(("film-episode", index))
                        .size_full()
                        .cursor_pointer()
                        .role(gpui::Role::Button)
                        .aria_label(format!("Play {}, {}", code(episode), episode.title))
                        .when_some(episode.overview.clone(), |card, overview| {
                            card.aria_description(overview)
                        })
                        .on_click(cx.listener(move |film, _, window, cx| {
                            film.play_episode(playing.clone(), window, cx)
                        })),
                    focus,
                    theme,
                    view.active,
                    view.keyboard,
                    0.0,
                    window,
                )
                .absolute()
                .inset_0(),
            );
            if matches!(self.account, Account::SignedIn(_)) {
                tile = tile.children(self.watched_toggle(episode, index, group, view, window, cx));
            }
        }
        tile
    }

    /// The words laid over a card's lower half: which episode, its name, what happens, and
    /// what pressing it does.
    fn episode_copy(
        &self,
        episode: &Episode,
        unaired: bool,
        resume: Option<&ResumePoint>,
        top: f32,
        theme: Theme,
    ) -> Div {
        let kind = if episode.season == 0 {
            "Special"
        } else {
            "Episode"
        };
        let eyebrow = if episode.numbered {
            format!("{kind} {}", episode.number)
        } else {
            kind.to_owned()
        };
        let overview = episode.overview.clone().filter(|_| !unaired);
        // What is left to know before pressing play, after the number: when it airs, or how
        // much is left of it.
        let note = match (unaired, resume) {
            (true, _) => Some(airs(episode)),
            (false, Some(point)) => {
                crate::film_display::format_time_left(point.offset_secs, Some(point.duration_secs))
                    .map(|left| format!("{left} left"))
            }
            (false, None) => None,
        };
        let eyebrow = match note {
            Some(note) => format!("{eyebrow} · {note}"),
            None => eyebrow,
        };
        // Along the card's bottom edge, as on a Continue card.
        let progress = resume.map(|point| crate::ui::progress::card_edge(point.progress()));
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(top))
            .bottom_0()
            // Set like a Home card's caption: the note over the name, both in capitals.
            .px(space::LG)
            .pt(space::LG)
            .pb(space::LG)
            .flex()
            .flex_col()
            .text_color(theme.ink)
            .child(
                div()
                    .body()
                    .text_color(theme.ink.opacity(0.82))
                    .truncate()
                    .child(eyebrow.clone()),
            )
            .child(
                div()
                    .title()
                    .mt(space::XXS)
                    .truncate()
                    .child(crate::ui::film_title(&episode.title)),
            )
            .when_some(overview, |copy, overview| {
                copy.child(
                    div()
                        .label()
                        .font_weight(gpui::FontWeight::NORMAL)
                        .mt(space::SM)
                        .text_color(theme.ink.opacity(0.78))
                        .line_clamp(2)
                        .text_ellipsis()
                        .child(overview),
                )
            })
            .children(progress)
    }
}

/// When an episode that is still to come airs.
fn airs(episode: &Episode) -> String {
    episode
        .released
        .as_deref()
        .and_then(crate::ticket::date)
        .map(|date| format!("Airs {date}"))
        .unwrap_or_else(|| "Coming soon".to_owned())
}

/// A card is its still plus room beneath for two lines of description.
fn card_height(width: f32) -> f32 {
    (width * CARD_RATIO).round()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn an_episode_to_come_says_when() {
        let mut episode = ep(1, 7);
        episode.released = None;
        assert_eq!(airs(&episode), "Coming soon");
        episode.released = Some("2027-01-09".into());
        assert_eq!(airs(&episode), "Airs Jan 9, 2027");
    }

    fn ep(season: u32, number: u32) -> Episode {
        Episode {
            id: format!("s{season}e{number}"),
            season,
            number,
            numbered: true,
            title: String::new(),
            overview: None,
            thumbnail: None,
            released: None,
            runtime: None,
            streams: None,
        }
    }

    #[test]
    fn a_finished_special_leaves_play_on_the_regular_episodes() {
        let regular = [ep(1, 1), ep(1, 2), ep(1, 3)];
        for specials_first in [false, true] {
            let mut episodes = regular.to_vec();
            let at = if specials_first { 0 } else { episodes.len() };
            episodes.insert(at, ep(0, 1));
            let play = |id: &str, standing, watched: &[&str]| {
                let pointer = EpisodePointer {
                    video_id: id.into(),
                    standing,
                };
                let watched = watched.iter().map(|id| id.to_string()).collect();
                match target(&episodes, Some(&pointer), &watched, "2026-01-01") {
                    Target::Play(episode) => episode.id.clone(),
                    other => format!("{other:?}"),
                }
            };
            let seen = ["s0e1", "s1e1", "s1e2"];
            assert_eq!(play("s0e1", Standing::Ended, &seen), "s1e3");
            assert_eq!(play("s0e1", Standing::Cleared, &seen), "s1e3");
            assert_eq!(play("s0e1", Standing::Ended, &["s0e1"]), "s1e1");
            assert_eq!(play("s0e1", Standing::Cleared, &["s0e1"]), "s1e1");
            assert_eq!(play("s1e1", Standing::Next, &seen), "s1e3");
            // Watching again is still where the account says.
            assert_eq!(play("s1e1", Standing::InProgress, &seen), "s1e1");
            assert_eq!(play("s1e2", Standing::Next, &seen), "s1e2");
            assert_eq!(play("s1e1", Standing::Next, &["s1e1", "s1e2"]), "s1e1");
        }
    }

    #[test]
    fn a_season_picked_by_hand_stays_when_play_moves_on() {
        assert!(follows_play(None, Some(0), Some(1)));
        assert!(!follows_play(None, Some(1), Some(1)));
        assert!(!follows_play(Some(0), Some(0), Some(1)));
    }

    #[test]
    fn seasons_become_tabs_with_specials_named() {
        let episodes = [ep(1, 1), ep(1, 2), ep(2, 1), ep(0, 1)];
        assert_eq!(
            tabs(&episodes),
            [
                Tab {
                    label: "Season 1".into(),
                    range: 0..2
                },
                Tab {
                    label: "Season 2".into(),
                    range: 2..3
                },
                Tab {
                    label: "Specials".into(),
                    range: 3..4
                },
            ]
        );
    }

    #[test]
    fn a_long_season_splits_into_stretches() {
        let episodes: Vec<_> = (1..=230).map(|number| ep(1, number)).collect();
        let labels: Vec<_> = tabs(&episodes).into_iter().map(|tab| tab.label).collect();
        assert_eq!(labels, ["1-100", "101-200", "201-230"]);
        let mut two = episodes;
        two.push(ep(2, 1));
        assert_eq!(tabs(&two)[0].label, "S1 1-100");
        assert_eq!(tabs(&two)[1].range, 100..200);
    }

    fn at(video_id: &str, standing: Standing) -> Option<EpisodePointer> {
        Some(EpisodePointer {
            video_id: video_id.into(),
            standing,
        })
    }

    #[test]
    fn play_goes_where_the_account_stands() {
        use Standing::*;
        let mut episodes = vec![ep(1, 1), ep(1, 2), ep(2, 1), ep(2, 2), ep(0, 1)];
        episodes[3].released = Some("2099-01-01".into());
        let seen = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
        let play = |pointer: Option<EpisodePointer>, watched: &[&str]| {
            let watched: HashSet<String> = seen(watched);
            match target(&episodes, pointer.as_ref(), &watched, "2026-01-01") {
                Target::Play(episode) => episode.id.clone(),
                other => format!("{other:?}"),
            }
        };
        assert_eq!(play(None, &[]), "s1e1", "never played");
        assert_eq!(play(None, &["s1e1", "s1e2"]), "s2e1", "across a season");
        assert_eq!(play(None, &["s2e1"]), "CaughtUp");
        assert_eq!(play(None, &["s0e1"]), "s1e1", "a special says nothing");
        assert_eq!(play(at("s1e2", InProgress), &["s1e2"]), "s1e2");
        // A rewatch goes on in order through episodes seen before.
        let all = ["s1e1", "s1e2", "s2e1"];
        assert_eq!(play(at("s1e2", Next), &all), "s1e2");
        assert_eq!(play(at("s1e1", Ended), &all), "s1e2");
        assert_eq!(play(at("s2e2", Next), &all), "CaughtUp", "not out yet");
        assert_eq!(play(at("s2e1", Ended), &all), "CaughtUp");
        assert_eq!(play(at("s2e1", Cleared), &all), "CaughtUp");
        // Finished when nothing followed; two have come out since, one marked by hand.
        assert_eq!(play(at("s1e1", Cleared), &["s1e1", "s1e2"]), "s2e1");
        assert_eq!(play(at("s1e2", Cleared), &["s1e1"]), "s1e2", "put away");
        assert_eq!(play(at("gone", Next), &["s1e1"]), "s1e2");
    }

    #[test]
    fn a_show_that_is_not_out_has_nothing_to_play() {
        let mut episodes = [ep(1, 1), ep(1, 2)];
        episodes[0].released = Some("2099-01-01".into());
        let play = |episodes| target(episodes, None, &HashSet::new(), "2026-01-01");
        assert_eq!(play(&episodes), Target::ComingSoon, "the undated one too");
        assert_eq!(play(&[]), Target::Nothing);
    }

    /// A show as the addon lists it, seasons in order and specials last, with air dates on
    /// either side of the day the test calls today.
    fn show() -> impl Strategy<Value = Vec<Episode>> {
        let date = prop_oneof![
            2 => Just(None),
            3 => proptest::sample::select(vec!["2025-12-31", "2026-01-01"]).prop_map(Some),
            3 => proptest::sample::select(vec!["2026-01-02", "2099-01-01"]).prop_map(Some),
        ];
        proptest::collection::btree_map((0..4u32, 1..5u32), date, 0..10).prop_map(|listed| {
            let mut episodes: Vec<Episode> = listed
                .into_iter()
                .map(|((season, number), date)| Episode {
                    released: date.map(str::to_owned),
                    ..ep(season, number)
                })
                .collect();
            episodes.sort_by_key(|ep| ep.season == 0);
            episodes
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Play pointed at an episode that had not aired (2990c7812, 615196c48).
        #[test]
        fn play_picks_an_aired_episode(
            episodes in show(),
            resume in proptest::option::of(any::<prop::sample::Index>()),
            stale_resume in any::<bool>(),
            standing in proptest::sample::select(vec![
                Standing::InProgress,
                Standing::Next,
                Standing::Ended,
                Standing::Cleared,
            ]),
            seen in proptest::collection::vec(any::<bool>(), 10),
        ) {
            let today = "2026-01-01";
            let airing = Airing::on(&episodes, today);
            let resume = match resume {
                Some(at) if !episodes.is_empty() => Some(at.get(&episodes).id.clone()),
                _ => stale_resume.then(|| "gone".to_owned()),
            };
            let watched: HashSet<String> = episodes
                .iter()
                .zip(&seen)
                .filter(|(_, seen)| **seen)
                .map(|(ep, _)| ep.id.clone())
                .collect();
            let pointer = resume.and_then(|id| at(&id, standing));
            let found = target(&episodes, pointer.as_ref(), &watched, today);
            let pointed = episodes
                .iter()
                .find(|ep| pointer.as_ref().is_some_and(|at| at.video_id == ep.id));
            match (pointed, standing) {
                (Some(resuming), Standing::InProgress) => {
                    prop_assert_eq!(found, Target::Play(resuming));
                }
                _ => match found {
                    Target::Play(ep) => prop_assert!(airing.aired(ep), "{ep:?} has not aired"),
                    Target::CaughtUp => {
                        prop_assert!(pointed.is_some() || !watched.is_empty());
                    }
                    Target::ComingSoon => {
                        prop_assert!(!episodes.iter().any(|ep| airing.aired(ep)));
                    }
                    Target::Nothing => prop_assert!(episodes.is_empty()),
                },
            }
        }
    }
}
