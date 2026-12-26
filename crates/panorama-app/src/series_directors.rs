//! Episode directors for series cards. Addons send no director for a series, so cards on screen
//! ask TMDB (with the user's key) and redraw as each answer lands.

use crate::{
    lookups::{self, Lookups, Progress},
    services::Services,
};
use gpui::App;
use panorama_core::addons::{FilmDetails, Kind};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::time::Instant;

/// Shows remembered at once. Past it the longest asked is forgotten, and asked again if its card
/// comes back.
const REMEMBERED: usize = 500;
/// Lookups running at once. Each is two requests in a row, so a screen of shows fills in a second
/// or two and artwork, asked for beside it, still gets most of the connection.
const AT_ONCE: usize = 4;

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

/// Ask for the directors of a series card on screen; nothing happens for films or credited series.
/// Its artwork goes first, so call this after asking for that: with few requests left before
/// TMDB's limit, directors would use up those the pictures need. The page is drawn again when the
/// artwork lands, or has taken too long.
pub fn want(film: &FilmDetails, services: Option<&Arc<Services>>, cx: &mut App) {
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
    lookups::want(&TABLE, &(film.kind, film.id.clone()), fetch, cx);
}
