//! The ratings a film's hover ticket and page show, from MDBList. An addon's lists often leave out
//! the IMDb rating its details have, so the one an addon sent only fills in for a missing one.
//! Cards on screen are asked about together, so a rating is usually there before the pointer is.
use crate::services::{RATING_FRESH, Services, now_ms};
use gpui::App;
use panorama_core::{
    addons::{FilmDetails, Kind},
    mdblist::{SHARED_BATCH, Scores, provider},
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant},
};

pub type RatingKey = (Kind, String);

pub type Answers = HashMap<RatingKey, (Scores, i64)>;

/// Cards drawn within this long of each other share a request.
const GATHER: Duration = Duration::from_millis(150);
/// After MDBList fails, nothing is asked for this long; tickets show only IMDb's rating meanwhile.
const PAUSE: Duration = Duration::from_secs(60);
/// Titles remembered at once. Past it all are forgotten and cards on screen ask again, which
/// the local store answers.
const REMEMBERED: usize = 5000;
/// Titles kept at once to fill a request with.
const CANDIDATES: usize = 100;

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
    known: Answers,
    fallback: HashMap<RatingKey, f32>,
    generation: u64,
    asked: HashSet<RatingKey>,
    queue: Vec<RatingKey>,
    /// Titles that follow the queued ones in their lists, to fill the request's spare room.
    candidates: Vec<RatingKey>,
    /// The candidates gone with the request under way, which count as asked until it settles.
    sent: Vec<RatingKey>,
    running: bool,
    paused_until: Option<Instant>,
}

impl Table {
    fn pending(&self, key: &RatingKey) -> bool {
        self.asked.contains(key)
    }

    fn shown(&mut self, film: &FilmDetails) -> Vec<Rating> {
        let key = (film.kind, film.id.clone());
        let imdb = film
            .imdb_rating
            .as_deref()
            .and_then(|imdb| imdb.trim().parse::<f32>().ok())
            .filter(|imdb| *imdb > 0.0 && *imdb <= 10.0);
        if let Some(value) = imdb {
            if self.fallback.len() >= REMEMBERED {
                self.fallback.clear();
            }
            self.fallback.entry(key.clone()).or_insert(value);
        }
        if self.pending(&key) {
            return vec![];
        }
        let imdb = self.fallback.get(&key).copied();
        let scores = self
            .known
            .get(&key)
            .map(|entry| entry.0)
            .unwrap_or_default();
        [
            scores.letterboxd.map(Rating::Letterboxd),
            scores.imdb.or(imdb).map(Rating::Imdb),
            scores.tomatoes.map(Rating::Tomatoes),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn fresh(&self, key: &RatingKey) -> bool {
        self.known
            .get(key)
            .is_some_and(|(_, updated)| *updated > now_ms() - RATING_FRESH.as_millis() as i64)
    }

    /// Whether `key` is new, queueing it.
    fn ask(&mut self, key: RatingKey, now: Instant) -> bool {
        if self.paused_until.is_some_and(|until| now < until) {
            return false;
        }
        if self.fresh(&key) {
            return false;
        }
        self.known.remove(&key);
        if self.known.len() >= REMEMBERED {
            self.known.clear();
        }
        if !self.asked.insert(key.clone()) {
            return false;
        }
        self.queue.push(key);
        true
    }

    /// Keep `following` as candidates. None of them starts a request.
    fn offer(&mut self, following: &[FilmDetails]) {
        for film in following {
            if self.candidates.len() >= CANDIDATES {
                break;
            }
            let key = (film.kind, film.id.clone());
            if !self.pending(&key) && !self.fresh(&key) && !self.candidates.contains(&key) {
                self.candidates.push(key);
            }
        }
    }

    /// The queued titles, and the candidates to go with them.
    fn take(&mut self) -> (Vec<RatingKey>, Vec<RatingKey>) {
        let batch = std::mem::take(&mut self.queue);
        let mut candidates = std::mem::take(&mut self.candidates);
        // A candidate may have been queued since it was offered.
        candidates.retain(|key| !self.fresh(key));
        candidates.retain(|key| self.asked.insert(key.clone()));
        self.sent.clone_from(&candidates);
        (batch, candidates)
    }

    fn reset(&mut self) {
        *self = Self {
            generation: self.generation.wrapping_add(1),
            ..Default::default()
        };
    }

    fn settle(&mut self, generation: u64, batch: Vec<RatingKey>, found: Answers, now: Instant) {
        if generation != self.generation {
            return;
        }
        // One left unanswered was never sent, so it is no failure, and its card may ask again.
        for key in std::mem::take(&mut self.sent) {
            self.asked.remove(&key);
            if let Some(answer) = found.get(&key) {
                self.known.insert(key, *answer);
            }
        }
        let mut failed = false;
        for key in batch {
            self.asked.remove(&key);
            if let Some(answer) = found.get(&key) {
                self.known.insert(key, *answer);
            } else {
                failed = true;
            }
        }
        if failed {
            self.asked.clear();
            self.queue.clear();
            self.candidates.clear();
            self.paused_until = Some(now + PAUSE);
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

/// Which candidates of `kind` go with the `wanted` titles: as many as fill their last request,
/// from a provider already in it, so no more requests are made. Both lists hold only titles the
/// local store lacks.
pub fn fill(kind: Kind, wanted: &[String], candidates: &[RatingKey]) -> Vec<String> {
    let asked: Vec<_> = wanted.iter().filter_map(|id| provider(id)).collect();
    if asked.is_empty() {
        return vec![];
    }
    let room = asked.len().next_multiple_of(SHARED_BATCH) - asked.len();
    let last = &asked[(asked.len() - 1) / SHARED_BATCH * SHARED_BATCH..];
    candidates
        .iter()
        .filter(|(other, id)| *other == kind && provider(id).is_some_and(|it| last.contains(&it)))
        .take(room)
        .map(|(_, id)| id.clone())
        .collect()
}

/// Ask once for a card's scores. `following` are the titles after it in its list, which may
/// share the request.
pub fn want(
    film: &FilmDetails,
    following: &[FilmDetails],
    services: Option<&Arc<Services>>,
    cx: &mut App,
) {
    ask_for(film.kind, &film.id, following, services, cx);
}

/// Ask once for a title's scores, before its details are known.
pub fn want_id(kind: Kind, id: &str, services: Option<&Arc<Services>>, cx: &mut App) {
    ask_for(kind, id, &[], services, cx);
}

fn ask_for(
    kind: Kind,
    id: &str,
    following: &[FilmDetails],
    services: Option<&Arc<Services>>,
    cx: &mut App,
) {
    let Some(services) = services.filter(|services| services.mdblist.is_some()) else {
        return;
    };
    let generation = {
        let mut table = table();
        if !table.ask((kind, id.to_owned()), Instant::now()) {
            return;
        }
        table.offer(following);
        if std::mem::replace(&mut table.running, true) {
            return;
        }
        table.generation
    };
    let services = services.clone();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(GATHER).await;
            let (batch, candidates) = {
                let mut table = table();
                if table.generation != generation {
                    break;
                }
                let (batch, candidates) = table.take();
                table.running = !batch.is_empty();
                (batch, candidates)
            };
            if batch.is_empty() {
                break;
            }
            let mut job = services.ratings(batch.clone(), candidates);
            let found = (&mut job.0).await.ok().flatten();
            table().settle(generation, batch, found.unwrap_or_default(), Instant::now());
            cx.update(|cx| cx.refresh_windows());
        }
    })
    .detach();
}

/// The MDBList key changed: cards on screen ask afresh.
pub fn forget() {
    table().reset();
}

/// Ratings for a fixture run, which has no MDBList client.
pub fn seed(ratings: impl IntoIterator<Item = (RatingKey, Scores)>) {
    table().known.extend(
        ratings
            .into_iter()
            .map(|(key, scores)| (key, (scores, now_ms()))),
    );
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
            0,
            batch,
            [
                (key("tt1"), (both, now_ms())),
                (key("tt2"), (Scores::default(), now_ms())),
                (key("tt4"), (critics, now_ms())),
            ]
            .into(),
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
        assert_eq!(table.shown(&film("tt1", None)), table.shown(&rated));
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
        table.settle(0, batch, Answers::new(), now);
        assert_eq!(table.shown(&film("tt1", Some("8.1"))), [Rating::Imdb(8.1)]);
        assert!(!table.ask(key("tt1"), now));
        assert!(table.ask(key("tt1"), now + PAUSE));
    }

    #[test]
    fn partial_failure_keeps_fresh_hits_and_retries_expired_or_failed_titles() {
        let now = Instant::now();
        let mut table = Table::default();
        for id in ["a", "b", "c"] {
            assert!(table.ask(key(id), now));
        }
        let batch = std::mem::take(&mut table.queue);
        let scores = Scores {
            imdb: Some(8.0),
            ..Default::default()
        };
        table.settle(
            0,
            batch,
            [
                (key("a"), (scores, now_ms())),
                (key("b"), (Scores::default(), 0)),
            ]
            .into(),
            now,
        );
        assert_eq!(table.shown(&film("a", None)), [Rating::Imdb(8.0)]);
        assert!(!table.ask(key("a"), now + PAUSE));
        assert!(table.ask(key("b"), now + PAUSE));
        assert!(table.ask(key("c"), now + PAUSE));
    }

    #[test]
    fn old_results_cannot_settle_a_new_request_for_the_same_title() {
        let mut table = Table::default();
        let now = Instant::now();
        table.ask(key("a"), now);
        table.reset();
        table.ask(key("a"), now);
        table.settle(
            0,
            vec![key("a")],
            [(key("a"), (Scores::default(), now_ms()))].into(),
            now,
        );
        table.settle(0, vec![key("a")], Answers::new(), now);
        assert!(table.pending(&key("a")));
        assert!(table.known.is_empty() && table.paused_until.is_none());
    }

    fn ids(prefix: &str, range: std::ops::Range<usize>) -> Vec<String> {
        range.map(|n| format!("{prefix}{n}")).collect()
    }

    #[test]
    fn candidates_only_fill_the_room_in_a_request_already_being_made() {
        let spare: Vec<_> = ids("tt", 100..130).iter().map(|id| key(id)).collect();
        let filled = |wanted: &[String]| fill(Kind::Movie, wanted, &spare);
        assert!(filled(&[]).is_empty());
        assert!(filled(&["kitsu:1".to_owned()]).is_empty());
        assert_eq!(filled(&ids("tt", 0..1)), ids("tt", 100..119));
        assert!(filled(&ids("tt", 0..20)).is_empty());
        assert_eq!(filled(&ids("tt", 0..21)), ids("tt", 100..119));

        let mixed = [
            key("tmdb:5"),
            (Kind::Series, "tt6".to_owned()),
            key("kitsu:7"),
            key("tt9"),
            key("tt8"),
        ];
        assert_eq!(fill(Kind::Movie, &ids("tt", 0..1), &mixed), ["tt9", "tt8"]);
        // Only the providers of the request with the room.
        let mut wanted = ids("tmdb:", 100..120);
        wanted.push("tt1".to_owned());
        assert_eq!(fill(Kind::Movie, &wanted, &mixed), ["tt9", "tt8"]);
    }

    #[test]
    fn unanswered_candidates_are_released_without_a_pause() {
        let now = Instant::now();
        let mut table = Table::default();
        assert!(table.ask(key("tt1"), now));
        table.offer(&[film("tt2", None), film("tt3", None), film("tt2", None)]);
        let (batch, candidates) = table.take();
        assert_eq!(candidates, [key("tt2"), key("tt3")]);
        assert!(!table.ask(key("tt2"), now), "under way");
        table.settle(
            0,
            batch,
            [
                (key("tt1"), (Scores::default(), now_ms())),
                (key("tt2"), (Scores::default(), now_ms())),
            ]
            .into(),
            now,
        );
        assert!(table.paused_until.is_none());
        assert!(!table.ask(key("tt2"), now), "answered");
        assert!(table.ask(key("tt3"), now), "left out");
    }

    /// Requests made scrolling 100 titles three to a row with nothing cached, each request
    /// answered before the next row shows.
    fn requests_to_scroll(filling: bool) -> usize {
        let films: Vec<_> = (1..=100).map(|n| film(&format!("tt{n}"), None)).collect();
        let (now, mut table, mut requests) = (Instant::now(), Table::default(), 0);
        for row in 0..films.len().div_ceil(3) {
            // The row above stays on screen.
            for index in row.saturating_sub(1) * 3..((row + 1) * 3).min(films.len()) {
                let film = &films[index];
                if table.ask((film.kind, film.id.clone()), now) && filling {
                    let after = &films[index + 1..];
                    table.offer(&after[..after.len().min(SHARED_BATCH - 1)]);
                }
            }
            let (batch, candidates) = table.take();
            let Some(&(kind, _)) = batch.first() else {
                continue;
            };
            let wanted: Vec<_> = batch.iter().map(|(_, id)| id.clone()).collect();
            let mut sent = batch.clone();
            sent.extend(
                fill(kind, &wanted, &candidates)
                    .into_iter()
                    .map(|id| (kind, id)),
            );
            requests += sent.len().div_ceil(SHARED_BATCH);
            let found = sent
                .into_iter()
                .map(|key| (key, (Scores::default(), now_ms())))
                .collect();
            table.settle(0, batch, found, now);
        }
        requests
    }

    #[test]
    fn scrolling_a_long_list_shares_requests() {
        assert_eq!(requests_to_scroll(false), 34);
        assert_eq!(requests_to_scroll(true), 5);
    }
}
