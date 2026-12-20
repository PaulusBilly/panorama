//! The artwork cards and pages show: TMDB's, so a film looks the same whichever addon listed it.
//! Addons disagree about a film's still, and search keeps the first one to answer, so the same
//! film used to change its picture from one search to the next. The addon's own artwork stands
//! in only for a title TMDB has none for, or when TMDB can't be reached.

use crate::services::Services;
use gpui::App;
use panorama_core::{
    addons::{FilmDetails, Kind},
    net::Priority,
    tmdb::Artwork,
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

/// Titles remembered at once. Past it the longest asked is forgotten; its answer is still stored.
const REMEMBERED: usize = 2000;
/// Lookups running at once, so a screen of cards fills together.
const AT_ONCE: usize = 8;
/// How long a card waits for TMDB before it shows the addon's artwork.
pub const PATIENCE: Duration = Duration::from_secs(3);
/// A failed lookup is tried again after this long.
const RETRY: Duration = Duration::from_secs(60);

/// What is known about a title's TMDB artwork.
#[derive(Clone, Debug, PartialEq)]
pub enum Lookup {
    /// TMDB is still being asked; showing the addon's artwork now would only be replaced.
    Pending,
    /// TMDB's artwork, or `None` to use the addon's.
    Settled(Option<Arc<Artwork>>),
}

struct Entry {
    asked: Instant,
    answer: Answer,
}

enum Answer {
    Waiting,
    Found(Option<Arc<Artwork>>),
    Failed(Instant),
}

/// A film and a show can share a `tmdb:` id.
type Title = (Kind, String);

#[derive(Default)]
struct Table {
    known: HashMap<Title, Entry>,
    /// The titles in `known`, oldest first.
    order: VecDeque<Title>,
    /// Newest last, and answered first: after a scroll that is what is on screen.
    queue: Vec<Title>,
    running: usize,
}

impl Table {
    /// Queues `title` unless it was asked for already, or failed only lately.
    fn ask(&mut self, title: &Title, now: Instant) -> bool {
        match self.known.get_mut(title) {
            Some(entry) => match entry.answer {
                // `asked` stays: the card already shows the addon's artwork and keeps it.
                Answer::Failed(at) if now.duration_since(at) >= RETRY => {
                    entry.answer = Answer::Waiting;
                }
                _ => return false,
            },
            None => {
                let answer = Answer::Waiting;
                self.known
                    .insert(title.clone(), Entry { asked: now, answer });
                self.order.push_back(title.clone());
                while self.order.len() > REMEMBERED {
                    if let Some(oldest) = self.order.pop_front() {
                        self.known.remove(&oldest);
                    }
                }
            }
        }
        self.queue.push(title.clone());
        true
    }

    fn settle(&mut self, title: &Title, answer: Option<Option<Artwork>>, now: Instant) {
        if let Some(entry) = self.known.get_mut(title) {
            entry.answer = match answer {
                Some(found) => Answer::Found(found.map(Arc::new)),
                None => Answer::Failed(now),
            };
        }
    }

    fn lookup(&self, title: &Title, now: Instant) -> Lookup {
        match self.known.get(title) {
            None => Lookup::Pending,
            Some(Entry { asked, answer }) => match answer {
                Answer::Found(found) => Lookup::Settled(found.clone()),
                Answer::Waiting if now.duration_since(*asked) < PATIENCE => Lookup::Pending,
                Answer::Waiting | Answer::Failed(_) => Lookup::Settled(None),
            },
        }
    }
}

static TABLE: LazyLock<Mutex<Table>> = LazyLock::new(Mutex::default);

fn table() -> std::sync::MutexGuard<'static, Table> {
    TABLE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Whether TMDB can be asked about `id`. Fixture runs have no TMDB client, and other catalogs'
/// ids mean nothing to it.
pub fn askable(id: &str, services: &Services) -> bool {
    services.tmdb.is_some() && (id.starts_with("tt") || id.starts_with("tmdb:"))
}

/// What to show for a title. One on screen is asked for the first time it is drawn, and windows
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
    let (title, now) = ((film.0, film.1.to_owned()), Instant::now());
    let mut held = table();
    let asked = on_screen && held.ask(&title, now);
    let start = asked && held.running < AT_ONCE;
    held.running += usize::from(start);
    let found = held.lookup(&title, now);
    drop(held);
    if start {
        let services = services.clone();
        cx.spawn(async move |cx| {
            loop {
                let next = {
                    let mut table = table();
                    let next = table.queue.pop();
                    table.running -= usize::from(next.is_none());
                    next
                };
                let Some(title) = next else { break };
                let mut job = services.artwork(Priority::Visible, title.0, title.1.clone());
                let answer = (&mut job.0).await.ok().flatten();
                table().settle(&title, answer, Instant::now());
                cx.update(|cx| cx.refresh_windows());
            }
        })
        .detach();
    }
    if asked {
        // A lookup that hangs lands nothing to redraw for.
        cx.spawn(async move |cx| {
            cx.background_executor().timer(PATIENCE).await;
            if matches!(
                table().lookup(&title, Instant::now()),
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
    if let Lookup::Settled(Some(found)) = table().lookup(&title, Instant::now()) {
        film.background = found.backdrop.clone().or(film.background);
        film.poster = found.poster.clone().or(film.poster);
    }
    film
}

#[cfg(test)]
mod tests {
    use super::*;

    fn film(id: &str) -> Title {
        (Kind::Movie, id.to_owned())
    }

    fn art() -> Artwork {
        Artwork {
            backdrop: Some("https://image.tmdb.org/t/p/original/a.jpg".parse().unwrap()),
            poster: None,
        }
    }

    #[test]
    fn a_title_is_asked_for_once_and_keeps_its_answer() {
        let (mut table, now) = (Table::default(), Instant::now());
        assert!(table.ask(&film("tt1"), now));
        assert!(!table.ask(&film("tt1"), now));
        assert_eq!(table.lookup(&film("tt1"), now), Lookup::Pending);
        table.settle(&film("tt1"), Some(Some(art())), now);
        let later = now + RETRY * 2;
        assert!(!table.ask(&film("tt1"), later));
        assert_eq!(
            table.lookup(&film("tt1"), later),
            Lookup::Settled(Some(Arc::new(art())))
        );
        // A title TMDB has nothing for is settled too.
        table.ask(&film("tt2"), now);
        table.settle(&film("tt2"), Some(None), now);
        assert!(!table.ask(&film("tt2"), later));
        assert_eq!(table.lookup(&film("tt2"), now), Lookup::Settled(None));
    }

    #[test]
    fn an_unreachable_tmdb_never_leaves_a_card_empty() {
        let (mut table, now) = (Table::default(), Instant::now());
        table.ask(&film("tt1"), now);
        assert_eq!(
            table.lookup(&film("tt1"), now + PATIENCE),
            Lookup::Settled(None),
            "a lookup that hangs gives way to the addon's artwork"
        );
        table.settle(&film("tt1"), None, now);
        assert_eq!(table.lookup(&film("tt1"), now), Lookup::Settled(None));
        assert!(!table.ask(&film("tt1"), now));
        // Asked again later, with the addon's artwork still showing meanwhile.
        assert!(table.ask(&film("tt1"), now + RETRY));
        assert_eq!(
            table.lookup(&film("tt1"), now + RETRY),
            Lookup::Settled(None)
        );
    }

    #[test]
    fn forgets_the_longest_asked_titles_past_its_limit() {
        let (mut table, now) = (Table::default(), Instant::now());
        for id in 0..REMEMBERED + 10 {
            table.ask(&film(&format!("tt{id}")), now);
        }
        assert_eq!(
            (table.known.len(), table.order.len()),
            (REMEMBERED, REMEMBERED)
        );
        assert!(table.ask(&film("tt0"), now));
    }
}
