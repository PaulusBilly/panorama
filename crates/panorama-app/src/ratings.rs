//! The ratings a film's hover ticket and page show, from MDBList. An addon's lists often leave out
//! the IMDb rating its details have, so the one an addon sent only fills in for a missing one.
//! Cards on screen are asked about together, so a rating is usually there before the pointer is.
use crate::services::Services;
use gpui::App;
use panorama_core::{
    addons::{FilmDetails, Kind},
    mdblist::Scores,
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant},
};

pub type RatingKey = (Kind, String);

/// Cards drawn within this long of each other share a request.
const GATHER: Duration = Duration::from_millis(150);
/// After MDBList fails, nothing is asked for this long; tickets show only IMDb's rating meanwhile.
const PAUSE: Duration = Duration::from_secs(60);
/// Titles remembered at once. Past it all are forgotten and cards on screen ask again, which
/// the local store answers.
const REMEMBERED: usize = 5000;

#[derive(Clone, Debug, PartialEq)]
pub enum Rating {
    /// Out of five.
    Letterboxd(f32),
    /// The share of critics who liked it, as a percentage.
    Tomatoes(u8),
    /// Out of ten.
    Imdb(f32),
}

#[derive(Default)]
struct Table {
    /// MDBList's scores once answered, empty for a title without any.
    known: HashMap<RatingKey, Scores>,
    asked: HashSet<RatingKey>,
    queue: Vec<RatingKey>,
    running: bool,
    paused_until: Option<Instant>,
}

impl Table {
    fn pending(&self, key: &RatingKey) -> bool {
        self.asked.contains(key) && !self.known.contains_key(key)
    }

    fn shown(&self, film: &FilmDetails) -> Vec<Rating> {
        let key = (film.kind, film.id.clone());
        // Still being asked: IMDb's would move over when Letterboxd's came.
        if self.pending(&key) {
            return vec![];
        }
        let imdb = film
            .imdb_rating
            .as_deref()
            .and_then(|imdb| imdb.trim().parse::<f32>().ok())
            .filter(|imdb| *imdb > 0.0 && *imdb <= 10.0);
        let scores = self.known.get(&key).copied().unwrap_or_default();
        [
            scores.letterboxd.map(Rating::Letterboxd),
            scores.imdb.or(imdb).map(Rating::Imdb),
            scores.tomatoes.map(Rating::Tomatoes),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Whether `key` is new, queueing it.
    fn ask(&mut self, key: RatingKey, now: Instant) -> bool {
        if self.paused_until.is_some_and(|until| now < until) {
            return false;
        }
        if self.asked.len() >= REMEMBERED {
            self.asked.clear();
            self.known.clear();
            self.queue.clear();
        }
        if !self.asked.insert(key.clone()) {
            return false;
        }
        self.queue.push(key);
        true
    }

    /// Records the answer for `batch`; a failed one is asked again after the pause.
    fn settle(
        &mut self,
        batch: Vec<RatingKey>,
        found: Option<HashMap<RatingKey, Scores>>,
        now: Instant,
    ) {
        let Some(found) = found else {
            self.asked.clear();
            self.queue.clear();
            self.asked.extend(self.known.keys().cloned());
            self.paused_until = Some(now + PAUSE);
            return;
        };
        for key in batch {
            // A changed key forgets what was asked with the old one.
            if self.asked.contains(&key) {
                let scores = found.get(&key).copied().unwrap_or_default();
                self.known.insert(key, scores);
            }
        }
    }
}

static TABLE: LazyLock<Mutex<Table>> = LazyLock::new(Mutex::default);

fn table() -> MutexGuard<'static, Table> {
    TABLE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The ratings to show for `film`, in the order they are set; none while they are being asked for.
pub fn shown(film: &FilmDetails) -> Vec<Rating> {
    table().shown(film)
}

/// Whether a title's scores are being asked for.
pub fn pending(kind: Kind, id: &str) -> bool {
    table().pending(&(kind, id.to_owned()))
}

/// Ask once for a card's scores.
pub fn want(film: &FilmDetails, services: Option<&Arc<Services>>, cx: &mut App) {
    want_id(film.kind, &film.id, services, cx);
}

/// Ask once for a title's scores, before its details are known.
pub fn want_id(kind: Kind, id: &str, services: Option<&Arc<Services>>, cx: &mut App) {
    let Some(services) = services.filter(|services| services.mdblist.is_some()) else {
        return;
    };
    {
        let mut table = table();
        if !table.ask((kind, id.to_owned()), Instant::now()) {
            return;
        }
        if std::mem::replace(&mut table.running, true) {
            return;
        }
    }
    let services = services.clone();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(GATHER).await;
            let batch = {
                let mut table = table();
                let batch = std::mem::take(&mut table.queue);
                table.running = !batch.is_empty();
                batch
            };
            if batch.is_empty() {
                break;
            }
            let mut job = services.ratings(batch.clone());
            let found = (&mut job.0).await.ok().flatten();
            table().settle(batch, found, Instant::now());
            cx.update(|cx| cx.refresh_windows());
        }
    })
    .detach();
}

/// The MDBList key changed: cards on screen ask afresh.
pub fn forget() {
    let mut table = table();
    *table = Table {
        running: table.running,
        ..Default::default()
    };
}

/// Ratings for a fixture run, which has no MDBList client.
pub fn seed(ratings: impl IntoIterator<Item = (RatingKey, Scores)>) {
    table().known.extend(ratings);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn film(id: &str, imdb: Option<&str>) -> FilmDetails {
        let mut film = crate::fixtures::films()[0].clone();
        film.id = id.into();
        film.imdb_rating = imdb.map(str::to_owned);
        film
    }
    fn key(id: &str) -> RatingKey {
        (Kind::Movie, id.into())
    }

    #[test]
    fn a_ticket_shows_every_rating_and_nothing_while_asking() {
        let now = Instant::now();
        let mut table = Table::default();
        let (rated, unrated) = (film("tt1", Some("8.1")), film("tt2", Some("7.0")));
        assert_eq!(table.shown(&rated), [Rating::Imdb(8.1)]);
        assert!(table.ask(key("tt1"), now) && table.ask(key("tt2"), now));
        assert!(!table.ask(key("tt1"), now), "asked once");
        assert_eq!(table.shown(&rated), []);
        assert!(table.ask(key("tt4"), now));
        let both = Scores {
            letterboxd: Some(4.2),
            imdb: None,
            tomatoes: Some(83),
        };
        let critics = Scores {
            letterboxd: None,
            imdb: Some(9.4),
            tomatoes: Some(96),
        };
        let batch = std::mem::take(&mut table.queue);
        table.settle(
            batch,
            Some([(key("tt1"), both), (key("tt4"), critics)].into()),
            now,
        );
        assert_eq!(
            table.shown(&rated),
            [
                Rating::Letterboxd(4.2),
                Rating::Imdb(8.1),
                Rating::Tomatoes(83)
            ]
        );
        assert_eq!(
            table.shown(&film("tt1", None)),
            [Rating::Letterboxd(4.2), Rating::Tomatoes(83)]
        );
        assert_eq!(table.shown(&unrated), [Rating::Imdb(7.0)]);
        assert_eq!(
            table.shown(&film("tt4", Some("9.5"))),
            table.shown(&film("tt4", None)),
            "the list and the page agree, whatever the addon sent each"
        );
        assert_eq!(
            table.shown(&film("tt4", None)),
            [Rating::Imdb(9.4), Rating::Tomatoes(96)]
        );
        for imdb in [None, Some("N/A"), Some("0")] {
            assert_eq!(table.shown(&film("tt3", imdb)), []);
        }
    }

    #[test]
    fn a_failure_falls_back_to_imdb_and_asks_again_after_the_pause() {
        let now = Instant::now();
        let mut table = Table::default();
        assert!(table.ask(key("tt1"), now));
        let batch = std::mem::take(&mut table.queue);
        table.settle(batch, None, now);
        assert_eq!(table.shown(&film("tt1", Some("8.1"))), [Rating::Imdb(8.1)]);
        assert!(!table.ask(key("tt1"), now));
        assert!(table.ask(key("tt1"), now + PAUSE));
    }
}
