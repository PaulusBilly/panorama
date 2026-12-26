//! Episode directors for series cards. Addons send no director for a series, so cards on screen
//! ask TMDB (with the user's key) and redraw as each answer lands.

use crate::{
    lookups::{self, Lookups, Progress},
    services::Services,
};
use gpui::{App, Window};
use panorama_core::addons::{FilmDetails, Kind};
use std::{
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::time::Instant;

/// Shows remembered at once. Past it the longest asked is forgotten, and asked again if its card
/// comes back.
const REMEMBERED: usize = 500;
/// Lookups running at once. Each is two requests in a row, so a screen of shows fills in a second
/// or two and artwork, asked for beside it, still gets most of the connection.
const AT_ONCE: usize = 4;
/// How long a card holds its credits line back for the directors, who come first in it. Past it
/// the line shows without them.
const PATIENCE: Duration = Duration::from_secs(3);

/// By a show's kind and id; empty when TMDB names none.
type Directors = Lookups<(Kind, String), Arc<[String]>>;

static TABLE: LazyLock<Mutex<Directors>> =
    LazyLock::new(|| Mutex::new(Lookups::new(REMEMBERED, AT_ONCE)));

/// The window starts drawing. Cards not drawn again are off screen.
pub fn next_frame() {
    lookups::lock(&TABLE).next_frame();
}

/// The directors a card shows: the addon's, or the episode directors TMDB has sent for a series.
pub fn names(film: &FilmDetails) -> Option<Arc<[String]>> {
    if !film.director.is_empty() {
        return Some(film.director.clone().into());
    }
    if film.kind == Kind::Movie {
        return None;
    }
    let show = (film.kind, film.id.clone());
    match lookups::lock(&TABLE).progress(&show, Instant::now()) {
        Some(Progress::Found(names)) if !names.is_empty() => Some(names),
        _ => None,
    }
}

/// How long a show's credits have read as they do now; `None` while they wait for its directors.
fn settled(table: &Directors, show: &(Kind, String), now: Instant) -> Option<Duration> {
    match table.progress(show, now) {
        None => Some(Duration::MAX),
        Some(Progress::Waiting(time)) => time.checked_sub(PATIENCE),
        Some(answer) => {
            let named = matches!(&answer, Progress::Found(names) if !names.is_empty());
            Some(match table.landed(show, now) {
                // Late, and nobody to add to what the line already says.
                Some((waited, _)) if waited >= PATIENCE && !named => Duration::MAX,
                Some((_, ago)) => ago,
                None => Duration::MAX,
            })
        }
    }
}

/// How far in a card's credits are, 0 to 1. A series' wait for its directors and fade in as one
/// line, so a name never pushes the country and year aside.
pub fn arrived(film: &FilmDetails, reduced: bool) -> f32 {
    if film.kind == Kind::Movie || !film.director.is_empty() {
        return 1.0;
    }
    if crate::artwork::pending(film.kind, &film.id) {
        return 0.0;
    }
    let show = (film.kind, film.id.clone());
    match settled(&lookups::lock(&TABLE), &show, Instant::now()) {
        None => 0.0,
        Some(_) if reduced => 1.0,
        Some(time) => crate::transition::bezier(
            (time.as_secs_f32() / crate::theme::DURATION_STANDARD.as_secs_f32()).min(1.0),
            crate::theme::EASE_EDITORIAL,
        ),
    }
}

/// Whether TMDB was asked about a series and has no directors for it.
pub fn unknown(film: &FilmDetails) -> bool {
    if film.kind == Kind::Movie || !film.director.is_empty() {
        return false;
    }
    let show = (film.kind, film.id.clone());
    match lookups::lock(&TABLE).progress(&show, Instant::now()) {
        Some(Progress::Found(names)) => names.is_empty(),
        Some(Progress::Failed) => true,
        _ => false,
    }
}

/// Ask for the directors of a series card on screen; nothing happens for films or credited series.
/// Its artwork goes first, so call this after asking for that: with few requests left before
/// TMDB's limit, directors would use up those the pictures need. The page is drawn again when the
/// artwork lands, or has taken too long.
pub fn want(film: &FilmDetails, services: Option<&Arc<Services>>, window: &Window, cx: &mut App) {
    let Some(services) = services.cloned() else {
        return;
    };
    if film.kind == Kind::Movie
        || !film.director.is_empty()
        || crate::artwork::pending(film.kind, &film.id)
    {
        return;
    }
    let fetch = move |(kind, id)| {
        // `knows` skips the Wikidata fallback, which has no directors.
        let mut job = services.titles(kind, id, true);
        async move { Some((&mut job.0).await.ok()??.directors.into()) }
    };
    let show = (film.kind, film.id.clone());
    if lookups::want(&TABLE, &show, fetch, cx) {
        // The credits show without directors then, and nothing lands to redraw for.
        cx.spawn(async move |cx| {
            cx.background_executor().timer(PATIENCE).await;
            cx.update(|cx| cx.refresh_windows());
        })
        .detach();
    }
    let settled = settled(&lookups::lock(&TABLE), &show, Instant::now());
    if settled.is_some_and(|time| time < crate::theme::DURATION_STANDARD) {
        window.request_animation_frame();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credits_wait_for_the_directors_but_not_for_ever() {
        let show = (Kind::Series, "tt1".to_owned());
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let asked = || {
            let mut table = Directors::new(10, 4);
            table.ask(&show, start);
            table
        };
        let named = || Some(vec!["Jane".to_owned()].into());
        let ms = |ms| Some(Duration::from_millis(ms));

        let mut table = asked();
        assert_eq!(settled(&table, &show, at(2900)), None);
        assert_eq!(settled(&table, &show, at(3100)), ms(100));
        // A late name fades the whole line in again; a late "nobody" leaves it alone.
        table.settle(&show, named(), at(5000));
        assert_eq!(settled(&table, &show, at(5050)), ms(50));
        let mut table = asked();
        table.settle(&show, None, at(5000));
        assert_eq!(settled(&table, &show, at(5050)), Some(Duration::MAX));

        for answer in [named(), None] {
            let mut table = asked();
            table.settle(&show, answer, at(400));
            assert_eq!(settled(&table, &show, at(450)), ms(50));
        }
        // Never asked about, as without a connection to TMDB.
        assert_eq!(
            settled(&Directors::new(10, 4), &show, start),
            Some(Duration::MAX)
        );
    }
}
