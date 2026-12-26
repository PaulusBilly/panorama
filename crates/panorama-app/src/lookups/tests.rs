//! Cards scrolled over a pretend TMDB, on a paused clock.

use super::*;
use panorama_core::addons::Kind;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};
use tokio::{
    sync::Notify,
    task::{LocalSet, spawn_local},
    time::{sleep, timeout},
};

const COLUMNS: usize = 3;
const ON_SCREEN: usize = 15;
const MINUTE: Duration = Duration::from_secs(60);
const FRAME: Duration = Duration::from_millis(16);

/// The shared Worker: `limit` requests in any minute, then 429s.
struct Tmdb {
    trip: Duration,
    limit: usize,
    /// Requests until then find no network.
    down_until: Option<Instant>,
    passed: RefCell<Vec<Instant>>,
    sent: RefCell<Vec<Instant>>,
    refused: Cell<usize>,
}

impl Tmdb {
    async fn request(&self) -> Option<()> {
        let now = Instant::now();
        self.sent.borrow_mut().push(now);
        if self.down_until.is_some_and(|until| now < until) {
            sleep(self.trip).await;
            return None;
        }
        if self.full(now) {
            self.refused.set(self.refused.get() + 1);
            sleep(Duration::from_millis(50)).await;
            return None;
        }
        self.passed.borrow_mut().push(now);
        sleep(self.trip).await;
        Some(())
    }
    /// Whether the last minute used the limit up, for every client on the network.
    fn full(&self, now: Instant) -> bool {
        let passed = self.passed.borrow();
        (passed.len().checked_sub(self.limit)).is_some_and(|nth| now - passed[nth] < MINUTE)
    }
    /// Seconds for which it was.
    fn full_for(&self) -> f32 {
        let passed = self.passed.borrow();
        let mut free = None;
        let mut full = Duration::ZERO;
        for (oldest, last) in passed
            .iter()
            .zip(passed.iter().skip(self.limit.saturating_sub(1)))
        {
            let from = free.map_or(*last, |free: Instant| free.max(*last));
            let until = *oldest + MINUTE;
            full += until.saturating_duration_since(from);
            free = Some(until);
        }
        full.as_secs_f32()
    }
    fn busiest_minute(&self) -> usize {
        let sent = self.sent.borrow();
        (0..sent.len())
            .map(|first| {
                let until = sent[first] + MINUTE;
                sent[first..].iter().take_while(|at| **at < until).count()
            })
            .max()
            .unwrap_or(0)
    }
}

type Table = Mutex<Lookups<(Kind, String), ()>>;

struct Page {
    directors: Table,
    art: Table,
    landed: Notify,
}

fn id(card: usize) -> String {
    format!("tt{card}")
}

fn found(table: &Table, title: &(Kind, String)) -> bool {
    lock(table).progress(title, Instant::now()) == Some(Progress::Found(()))
}

impl Page {
    fn frame(&self) {
        lock(&self.directors).next_frame();
        lock(&self.art).next_frame();
    }
    /// Each of a show's directors and artwork as [`want`] asks for them, with `trips` requests
    /// in a row.
    fn want(
        self: &Rc<Self>,
        table: fn(&Page) -> &Table,
        title: &(Kind, String),
        trips: usize,
        tmdb: &Rc<Tmdb>,
    ) {
        {
            let mut table = lock(table(self));
            if !table.ask(title, Instant::now()) || !table.start() {
                return;
            }
        }
        let (page, tmdb) = (self.clone(), tmdb.clone());
        spawn_local(async move {
            let fetch = |_| async {
                for _ in 0..trips {
                    tmdb.request().await?;
                }
                Some(())
            };
            work(table(&page), fetch, sleep, || page.landed.notify_one()).await;
        });
    }
    fn busy(&self) -> bool {
        lock(&self.directors).running + lock(&self.art).running > 0
    }
}

struct Scene {
    kind: Kind,
    directors: bool,
    art: bool,
    trip: u64,
    limit: usize,
    down: u64,
    /// Scrolls, each to a card over so many milliseconds, from the first.
    legs: Vec<(usize, u64)>,
    /// How long to stay at the end, redrawing once a second as a moving pointer would.
    stay: u64,
}

impl Default for Scene {
    fn default() -> Self {
        Self {
            kind: Kind::Series,
            directors: true,
            art: false,
            trip: 200,
            limit: 300,
            down: 0,
            legs: vec![],
            stay: 1500,
        }
    }
}

#[derive(Debug)]
#[allow(dead_code, reason = "some are only printed")]
struct Seen {
    /// Seconds after the scroll stopped until every card on screen had them.
    directors: Option<f32>,
    art: Option<f32>,
    /// Requests by the time the scroll stopped, and in all.
    by_stop: usize,
    sent: usize,
    refused: usize,
    busiest_minute: usize,
    full_for: f32,
}

impl Scene {
    fn run(self, name: &str) -> Seen {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        let seen = LocalSet::new().block_on(&runtime, self.play());
        println!("{name}: {seen:?}");
        seen
    }
    async fn play(self) -> Seen {
        let page = Rc::new(Page {
            directors: Mutex::new(Lookups::new(500, 4)),
            art: Mutex::new(Lookups::new(2000, 8)),
            landed: Notify::new(),
        });
        let tmdb = Rc::new(Tmdb {
            trip: Duration::from_millis(self.trip),
            limit: self.limit,
            down_until: Some(Instant::now() + Duration::from_millis(self.down)),
            passed: RefCell::default(),
            sent: RefCell::default(),
            refused: Cell::default(),
        });
        let draw = |top: usize| {
            page.frame();
            let top = top / COLUMNS * COLUMNS;
            for card in top..top + ON_SCREEN {
                let title = (self.kind, id(card));
                if self.art {
                    page.want(|page| &page.art, &title, 1, &tmdb);
                }
                // As `missing_credits::want` has it.
                let art = lock(&page.art).progress(&title, Instant::now());
                if self.directors && !matches!(art, Some(Progress::Waiting(_))) {
                    page.want(|page| &page.directors, &title, 2, &tmdb);
                }
            }
            top
        };
        let mut top = 0;
        for (to, over) in &self.legs {
            let (from, began) = (top, Instant::now());
            let over = Duration::from_millis(*over);
            while began.elapsed() < over {
                let done = began.elapsed().as_secs_f32() / over.as_secs_f32();
                draw((from as f32 + (*to as f32 - from as f32) * done) as usize);
                sleep(FRAME).await;
            }
            top = *to;
        }
        let stopped = Instant::now();
        let by_stop = tmdb.sent.borrow().len();
        let mut done = HashMap::new();
        while stopped.elapsed() < Duration::from_secs(self.stay) {
            let first = draw(top);
            let mut cards = first..first + ON_SCREEN;
            if self.directors
                && cards
                    .clone()
                    .all(|card| found(&page.directors, &(self.kind, id(card))))
            {
                done.entry("directors").or_insert(stopped.elapsed());
            }
            if self.art && cards.all(|card| found(&page.art, &(self.kind, id(card)))) {
                done.entry("art").or_insert(stopped.elapsed());
            }
            // Nothing redraws a still page but an answer, or a pointer moving over it.
            let _ = timeout(Duration::from_secs(1), page.landed.notified()).await;
        }
        assert!(!page.busy() || self.stay < 60, "still asking at the end");
        let secs = |what| done.get(what).map(Duration::as_secs_f32);
        Seen {
            directors: secs("directors"),
            art: secs("art"),
            by_stop,
            sent: tmdb.sent.borrow().len(),
            refused: tmdb.refused.get(),
            busiest_minute: tmdb.busiest_minute(),
            full_for: tmdb.full_for(),
        }
    }
}

fn fling(cards: usize, over: u64) -> Scene {
    Scene {
        art: true,
        legs: vec![(cards, over)],
        ..Scene::default()
    }
}

fn there_and_back() -> Vec<(usize, u64)> {
    vec![(400, 4000), (0, 4000)]
}

#[test]
fn shows_on_screen_are_not_held_up_by_those_scrolled_past() {
    let seen = fling(200, 2000).run("past 200 shows");
    assert!(seen.directors.unwrap() < 5.0 && seen.art.unwrap() < 2.0);
}

#[test]
fn a_fling_leaves_the_shared_limit_to_the_page_it_stops_on() {
    let films = Scene {
        kind: Kind::Movie,
        directors: false,
        ..fling(1000, 10_000)
    };
    for (scene, name) in [
        (films, "past 1000 films"),
        (fling(1000, 10_000), "past 1000 shows"),
    ] {
        let seen = scene.run(name);
        assert_eq!(seen.refused, 0);
        assert!(seen.sent < 100 && seen.art.unwrap() < 2.0);
    }
}

#[test]
fn a_title_scrolled_past_is_asked_for_when_it_comes_back() {
    let seen = Scene {
        legs: there_and_back(),
        ..fling(0, 0)
    }
    .run("there and back");
    assert!(seen.directors.unwrap() < 5.0 && seen.art.unwrap() < 2.0);
    assert_eq!(seen.refused, 0);
}

/// Twenty requests before the limit, and a page of shows needs 45.
#[test]
fn artwork_gets_the_last_requests_before_the_limit() {
    let seen = Scene {
        art: true,
        limit: 20,
        ..Scene::default()
    }
    .run("20 left of the limit");
    assert!(seen.art.unwrap() < 1.0);
}

#[test]
fn a_failed_lookup_is_asked_again_but_not_at_once() {
    let seen = Scene {
        down: 5000,
        art: true,
        stay: 180,
        ..Scene::default()
    }
    .run("offline for 5 s");
    assert!(seen.directors.unwrap() < 70.0 && seen.art.unwrap() < 70.0);
    // Fifteen shows: one refused request for each lookup, then three that answer.
    assert_eq!(seen.sent, 15 * 2 + 15 * 3);
}

type Titles = Lookups<u32, &'static str>;

#[test]
fn a_title_is_asked_for_once_and_keeps_its_answer() {
    let (mut titles, now) = (Titles::new(10, 1), Instant::now());
    assert!(titles.ask(&1, now));
    assert!(!titles.ask(&1, now));
    assert_eq!(titles.turn(now), Turn::Ask(1));
    titles.settle(&1, Some("found"), now);
    let later = now + RETRY * 2;
    assert!(!titles.ask(&1, later));
    assert_eq!(titles.progress(&1, later), Some(Progress::Found("found")));
    assert_eq!(titles.turn(later), Turn::Done);
}

#[test]
fn a_title_scrolled_past_waits_for_its_card_to_return() {
    let (mut titles, now) = (Titles::new(10, 1), Instant::now());
    titles.ask(&1, now);
    titles.next_frame();
    titles.ask(&2, now);
    titles.next_frame();
    titles.ask(&2, now);
    let settled = now + SETTLE;
    assert_eq!(titles.turn(now), Turn::Wait(SETTLE));
    assert_eq!(titles.turn(settled), Turn::Ask(2));
    assert_eq!(titles.turn(settled), Turn::Done);
    assert_eq!(titles.progress(&1, settled), None);
    assert!(titles.ask(&1, settled));
    // Its card doesn't start over with how long it waits for a picture.
    let waited = Progress::Waiting(SETTLE);
    assert_eq!(titles.progress(&1, settled), Some(waited));
    // A failed one scrolled past before its second turn has still failed.
    titles.settle(&2, None, settled);
    assert!(titles.ask(&2, settled + RETRY));
    titles.next_frame();
    titles.next_frame();
    titles.turn(settled + RETRY);
    assert_eq!(titles.progress(&2, settled + RETRY), Some(Progress::Failed));
}

#[test]
fn forgets_the_longest_asked_titles_past_its_limit() {
    let (mut titles, now) = (Titles::new(10, 1), Instant::now());
    for title in 0..15 {
        titles.ask(&title, now);
    }
    assert_eq!(
        (titles.known.len(), titles.order.len(), titles.queue.len()),
        (10, 10, 10)
    );
    assert!(titles.ask(&0, now));
}

/// Run with `--ignored --nocapture`.
#[test]
#[ignore = "prints how long cards wait and what they send"]
fn scroll_scenes() {
    // Alone, without the limit, as the brief has it.
    Scene {
        limit: 1_000_000,
        ..Scene::default()
    }
    .run("cold directors, no limit");
    Scene {
        limit: 1_000_000,
        legs: vec![(200, 2000)],
        ..Scene::default()
    }
    .run("past 200 shows, directors, no limit");
    // As a page of shows asks: directors and artwork, through the Worker.
    Scene {
        art: true,
        ..Scene::default()
    }
    .run("cold shows");
    Scene {
        art: true,
        legs: vec![(200, 2000)],
        ..Scene::default()
    }
    .run("past 200 shows");
    Scene {
        art: true,
        legs: vec![(200, 20000)],
        ..Scene::default()
    }
    .run("past 200 shows in 20 s");
    Scene {
        directors: false,
        art: true,
        kind: Kind::Movie,
        legs: vec![(1000, 10_000)],
        ..Scene::default()
    }
    .run("past 1000 films in 10 s");
    Scene {
        art: true,
        legs: vec![(1000, 10_000)],
        ..Scene::default()
    }
    .run("past 1000 shows in 10 s");
    Scene {
        art: true,
        legs: there_and_back(),
        ..Scene::default()
    }
    .run("400 shows there and back");
    Scene {
        directors: false,
        art: true,
        kind: Kind::Movie,
        legs: there_and_back(),
        ..Scene::default()
    }
    .run("400 films there and back");
    Scene {
        trip: 1000,
        art: true,
        ..Scene::default()
    }
    .run("1 s, cold shows");
    Scene {
        trip: 1000,
        art: true,
        legs: vec![(200, 2000)],
        ..Scene::default()
    }
    .run("1 s, past 200 shows");
    Scene {
        trip: 1000,
        art: true,
        legs: there_and_back(),
        ..Scene::default()
    }
    .run("1 s, 400 shows there and back");
    Scene {
        limit: 20,
        art: true,
        ..Scene::default()
    }
    .run("20 left of the limit, cold shows");
    Scene {
        down: 5000,
        art: true,
        ..Scene::default()
    }
    .run("offline 5 s, cold shows");
    // Reading: a screen every three seconds for a minute.
    let reading = || {
        (1..20)
            .flat_map(|n| [(n * 15, 300), (n * 15, 2700)])
            .collect::<Vec<_>>()
    };
    Scene {
        art: true,
        legs: reading(),
        ..Scene::default()
    }
    .run("reading shows, a screen every 3 s");
    Scene {
        directors: false,
        kind: Kind::Movie,
        art: true,
        legs: reading(),
        ..Scene::default()
    }
    .run("reading films, a screen every 3 s");
}

#[test]
fn a_renamed_title_keeps_its_answer() {
    let (mut table, now) = (Lookups::<&str, u8>::new(10, 1), Instant::now());
    table.ask(&"tmdb:1", now);
    table.rename(&"tmdb:1", &"tt1");
    assert_eq!(table.progress(&"tt1", now), None, "nothing to keep yet");
    table.settle(&"tmdb:1", Some(1), now);
    table.rename(&"tmdb:1", &"tt1");
    assert_eq!(table.progress(&"tt1", now), Some(Progress::Found(1)));
    assert!(!table.ask(&"tt1", now), "it isn't asked for again");
    table.settle(&"tt1", Some(2), now);
    table.rename(&"tmdb:1", &"tt1");
    assert_eq!(table.progress(&"tt1", now), Some(Progress::Found(2)));
}

#[test]
fn an_answer_that_came_with_something_else_is_not_asked_for() {
    let (mut table, now) = (Lookups::<&str, u8>::new(10, 1), Instant::now());
    table.learn(&"tmdb:1", 1, now);
    assert_eq!(table.progress(&"tmdb:1", now), Some(Progress::Found(1)));
    assert!(!table.ask(&"tmdb:1", now));
    assert_eq!(table.turn(now), Turn::Done);
    table.learn(&"tmdb:1", 2, now);
    assert_eq!(table.progress(&"tmdb:1", now), Some(Progress::Found(1)));
}

#[test]
fn a_request_still_running_does_not_replace_an_answer_that_came_first() {
    let (mut table, now) = (Lookups::<&str, u8>::new(10, 1), Instant::now());
    table.ask(&"tmdb:1", now);
    assert_eq!(table.turn(now), Turn::Ask("tmdb:1"));
    table.learn(&"tmdb:1", 1, now);
    table.finish(&"tmdb:1", None, now);
    table.finish(&"tmdb:1", Some(2), now);
    assert_eq!(table.progress(&"tmdb:1", now), Some(Progress::Found(1)));
}
