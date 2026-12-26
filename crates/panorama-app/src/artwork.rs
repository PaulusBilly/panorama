//! The artwork cards and pages show: TMDB's, so a film looks the same whichever addon listed it.
//! Addons disagree about a film's still, and search keeps the first one to answer, so the same
//! film used to change its picture from one search to the next. The addon's own artwork stands
//! in only for a title TMDB has none for, or when TMDB can't be reached.

use crate::{
    lookups::{self, Lookups, Progress},
    services::Services,
};
use gpui::App;
use panorama_core::{
    addons::{FilmDetails, Kind},
    net::Priority,
    tmdb::Artwork,
};
use std::{
    sync::{Arc, LazyLock, Mutex, MutexGuard},
    time::Duration,
};
use tokio::time::Instant;

/// Titles remembered at once. Past it the longest asked is forgotten; its answer is still stored.
const REMEMBERED: usize = 2000;
/// Lookups running at once, so a screen of cards fills together.
const AT_ONCE: usize = 8;
/// How long a card waits for TMDB before it shows the addon's artwork.
pub const PATIENCE: Duration = Duration::from_secs(3);

/// What is known about a title's TMDB artwork.
#[derive(Clone, Debug, PartialEq)]
pub enum Lookup {
    /// TMDB is still being asked; showing the addon's artwork now would only be replaced.
    Pending,
    /// TMDB's artwork, or `None` to use the addon's.
    Settled(Option<Arc<Artwork>>),
}

/// A film and a show can share a `tmdb:` id.
type Title = (Kind, String);
/// `None` for a title TMDB has no artwork for.
type Table = Lookups<Title, Option<Arc<Artwork>>>;

static TABLE: LazyLock<Mutex<Table>> =
    LazyLock::new(|| Mutex::new(Lookups::new(REMEMBERED, AT_ONCE)));

fn table() -> MutexGuard<'static, Table> {
    lookups::lock(&TABLE)
}

/// The window starts drawing. Cards not drawn again are off screen.
pub fn next_frame() {
    table().next_frame();
}

fn shown(table: &Table, title: &Title, now: Instant) -> Lookup {
    match table.progress(title, now) {
        None => Lookup::Pending,
        Some(Progress::Found(found)) => Lookup::Settled(found),
        Some(Progress::Waiting(time)) if time < PATIENCE => Lookup::Pending,
        Some(Progress::Waiting(_) | Progress::Failed) => Lookup::Settled(None),
    }
}

/// A title's card goes on under another id, with the artwork it shows.
pub fn rename(kind: Kind, from: &str, to: &str) {
    table().rename(&(kind, from.to_owned()), &(kind, to.to_owned()));
}

/// Whether a card on screen still waits for its artwork.
pub fn pending(kind: Kind, id: &str) -> bool {
    let progress = table().progress(&(kind, id.to_owned()), Instant::now());
    matches!(progress, Some(Progress::Waiting(time)) if time < PATIENCE)
}

/// Whether TMDB can be asked about `id`. Fixture runs have no TMDB client, and other catalogs'
/// ids mean nothing to it.
pub fn askable(id: &str, services: &Services) -> bool {
    services.tmdb.is_some() && (id.starts_with("tt") || id.starts_with("tmdb:"))
}

/// What to show for a title. One on screen is asked for when it is first drawn, and windows
/// redraw when its answer lands.
pub fn lookup(
    film: (Kind, &str),
    on_screen: bool,
    services: Option<&Arc<Services>>,
    cx: &mut App,
) -> Lookup {
    let Some(services) = services.filter(|services| askable(film.1, services)) else {
        return Lookup::Settled(None);
    };
    let title = (film.0, film.1.to_owned());
    let services = services.clone();
    let fetch = move |title: Title| {
        let mut job = services.artwork(Priority::Visible, title.0, title.1.clone());
        async move {
            let found = (&mut job.0).await.ok()??;
            if let Some(art) = &found {
                if let Some(imdb) = &art.imdb {
                    crate::filmography::learn(title.0, &title.1, imdb);
                }
                crate::missing_credits::learn(title.0, &title.1, art);
            }
            Some(found.map(Arc::new))
        }
    };
    let asked = on_screen && lookups::want(&TABLE, &title, fetch, cx);
    let found = shown(&table(), &title, Instant::now());
    if asked {
        // A lookup that hangs lands nothing to redraw for.
        cx.spawn(async move |cx| {
            cx.background_executor().timer(PATIENCE).await;
            if matches!(
                shown(&table(), &title, Instant::now()),
                Lookup::Settled(None)
            ) {
                cx.update(|cx| cx.refresh_windows());
            }
        })
        .detach();
    }
    found
}

/// The stills to try for a title, best first, each with whether it is a poster. Backdrops
/// outrank posters, TMDB's outrank an addon's, and earlier `films` outrank later ones.
pub fn stills<'a, const N: usize>(
    art: Option<&'a Artwork>,
    films: [Option<&'a FilmDetails>; N],
) -> impl Iterator<Item = (&'a url::Url, bool)> {
    let backdrops = films
        .into_iter()
        .map(|film| film.and_then(|film| film.background.as_ref()));
    let posters = films
        .into_iter()
        .map(|film| film.and_then(|film| film.poster.as_ref()));
    let backdrop = art.and_then(|art| art.backdrop.as_ref());
    let poster = art.and_then(|art| art.poster.as_ref());
    let backdrops = std::iter::once(backdrop).chain(backdrops);
    let posters = std::iter::once(poster).chain(posters);
    backdrops
        .flatten()
        .map(|url| (url, false))
        .chain(posters.flatten().map(|url| (url, true)))
}

/// `film` with TMDB's artwork in place of its addon's, where TMDB's is known: what a card hands
/// to the page it opens, so the page keeps the picture the card showed.
pub fn dressed(mut film: FilmDetails) -> FilmDetails {
    let title = (film.kind, film.id.clone());
    if let Lookup::Settled(Some(found)) = shown(&table(), &title, Instant::now()) {
        film.background = found.backdrop.clone().or(film.background);
        film.poster = found.poster.clone().or(film.poster);
    }
    film
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lookups::RETRY;

    fn film(id: &str) -> Title {
        (Kind::Movie, id.to_owned())
    }

    fn art() -> Artwork {
        Artwork {
            backdrop: Some("https://image.tmdb.org/t/p/original/a.jpg".parse().unwrap()),
            poster: None,
            ..Default::default()
        }
    }

    #[test]
    fn an_unreachable_tmdb_never_leaves_a_card_empty() {
        let (mut table, now) = (Table::new(REMEMBERED, AT_ONCE), Instant::now());
        table.ask(&film("tt1"), now);
        assert_eq!(shown(&table, &film("tt1"), now), Lookup::Pending);
        assert_eq!(
            shown(&table, &film("tt1"), now + PATIENCE),
            Lookup::Settled(None),
            "a lookup that hangs gives way to the addon's artwork"
        );
        table.settle(&film("tt1"), None, now);
        assert_eq!(shown(&table, &film("tt1"), now), Lookup::Settled(None));
        assert!(!table.ask(&film("tt1"), now));
        // Asked again later, with the addon's artwork still showing meanwhile.
        assert!(table.ask(&film("tt1"), now + RETRY));
        assert_eq!(
            shown(&table, &film("tt1"), now + RETRY),
            Lookup::Settled(None)
        );
        table.settle(&film("tt1"), Some(Some(Arc::new(art()))), now + RETRY);
        assert_eq!(
            shown(&table, &film("tt1"), now + RETRY),
            Lookup::Settled(Some(Arc::new(art())))
        );
    }
}
