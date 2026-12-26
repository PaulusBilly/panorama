//! What cards on screen ask TMDB: several titles at once, the newest drawn first, and none for a
//! card scrolled past before its turn. It is asked for again once it comes back into view.
//!
//! Panorama's TMDB key allows each network 300 requests a minute, film pages included, so a
//! title nobody is looking at must not use one up.

use gpui::App;
use std::{
    collections::{HashMap, VecDeque},
    hash::Hash,
    sync::{Mutex, MutexGuard},
    time::Duration,
};
use tokio::time::Instant;

/// A failed lookup is tried again after this long.
pub const RETRY: Duration = Duration::from_secs(60);
/// While titles are scrolled past unasked, how long a new one stays on screen before its turn.
/// At a fling each is there for less, and otherwise every free place would go to one on its
/// way out.
const SETTLE: Duration = Duration::from_millis(200);

#[derive(Clone)]
struct Entry<V> {
    asked: Instant,
    /// When it last came into view with nothing known.
    queued: Instant,
    /// The frame that drew it last.
    drawn: u64,
    /// When its last answer, or failure, came.
    landed: Option<Instant>,
    answer: Answer<V>,
}

#[derive(Clone)]
enum Answer<V> {
    /// Its turn or its answer; after a failure, when that was.
    Waiting(Option<Instant>),
    /// Scrolled past before its turn.
    Passed,
    Found(V),
    Failed(Instant),
}

/// How a title's lookup is going.
#[derive(Debug, PartialEq)]
pub enum Progress<V> {
    /// Asked for this long, unanswered.
    Waiting(Duration),
    Found(V),
    Failed,
}

/// What a free place does next.
#[derive(Debug, PartialEq)]
enum Turn<K> {
    Ask(K),
    Wait(Duration),
    Done,
}

pub struct Lookups<K, V> {
    /// Titles remembered at once. Past it the longest asked is forgotten.
    remembered: usize,
    at_once: usize,
    known: HashMap<K, Entry<V>>,
    /// The titles in `known`, oldest first.
    order: VecDeque<K>,
    /// Newest last, and answered first.
    queue: Vec<K>,
    running: usize,
    frame: u64,
    /// When a title was last dropped for having been scrolled past.
    passed: Option<Instant>,
}

impl<K: Clone + Eq + Hash, V: Clone> Lookups<K, V> {
    pub fn new(remembered: usize, at_once: usize) -> Self {
        Self {
            remembered,
            at_once,
            known: HashMap::new(),
            order: VecDeque::new(),
            queue: vec![],
            running: 0,
            frame: 0,
            passed: None,
        }
    }

    /// The window starts drawing. Counted once a draw, however many pages are in it, or the
    /// titles of one page would look scrolled past when another is drawn over it.
    pub fn next_frame(&mut self) {
        self.frame += 1;
    }

    /// Notes that `title` is on screen, and queues it unless it was asked for already or failed
    /// only lately. Whether it was queued.
    pub fn ask(&mut self, title: &K, now: Instant) -> bool {
        let drawn = self.frame;
        match self.known.get_mut(title) {
            Some(entry) => {
                entry.drawn = drawn;
                entry.answer = match entry.answer {
                    Answer::Passed => {
                        entry.queued = now;
                        Answer::Waiting(None)
                    }
                    // `asked` stays in both: a card that already did without an answer goes on so.
                    Answer::Failed(at) if now.duration_since(at) >= RETRY => {
                        Answer::Waiting(Some(at))
                    }
                    _ => return false,
                };
            }
            None => {
                let entry = Entry {
                    asked: now,
                    queued: now,
                    drawn,
                    landed: None,
                    answer: Answer::Waiting(None),
                };
                self.known.insert(title.clone(), entry);
                self.order.push_back(title.clone());
                while self.order.len() > self.remembered {
                    if let Some(oldest) = self.order.pop_front() {
                        self.known.remove(&oldest);
                        self.queue.retain(|queued| *queued != oldest);
                    }
                }
            }
        }
        self.queue.push(title.clone());
        true
    }

    pub fn progress(&self, title: &K, now: Instant) -> Option<Progress<V>> {
        let entry = self.known.get(title)?;
        match &entry.answer {
            Answer::Waiting(_) => Some(Progress::Waiting(now.duration_since(entry.asked))),
            Answer::Passed => None,
            Answer::Found(found) => Some(Progress::Found(found.clone())),
            Answer::Failed(_) => Some(Progress::Failed),
        }
    }

    /// How long `title` was waited for before its last answer, and how long ago that came.
    pub fn landed(&self, title: &K, now: Instant) -> Option<(Duration, Duration)> {
        let entry = self.known.get(title)?;
        let landed = entry.landed?;
        Some((
            landed.duration_since(entry.asked),
            now.duration_since(landed),
        ))
    }

    /// The next title to ask for, dropping those scrolled past.
    fn turn(&mut self, now: Instant) -> Turn<K> {
        let (known, frame) = (&mut self.known, self.frame);
        let mut passed = false;
        self.queue.retain(|title| {
            let Some(entry) = known.get_mut(title) else {
                return false;
            };
            // The frame being drawn may not have come to it yet.
            let here = entry.drawn + 1 >= frame;
            if !here {
                entry.answer = match entry.answer {
                    Answer::Waiting(Some(failed)) => Answer::Failed(failed),
                    _ => Answer::Passed,
                };
                passed = true;
            }
            here
        });
        if passed {
            self.passed = Some(now);
        }
        let flung = (self.passed).is_some_and(|at| now.duration_since(at) < SETTLE);
        let mut wait = None;
        for index in (0..self.queue.len()).rev() {
            let shown = now.duration_since(self.known[&self.queue[index]].queued);
            if !flung || shown >= SETTLE {
                return Turn::Ask(self.queue.remove(index));
            }
            wait = Some(SETTLE - shown);
        }
        wait.map_or(Turn::Done, Turn::Wait)
    }

    /// Keeps the answer, or that there was none.
    pub fn settle(&mut self, title: &K, answer: Option<V>, now: Instant) {
        if let Some(entry) = self.known.get_mut(title) {
            entry.landed = Some(now);
            entry.answer = answer.map_or(Answer::Failed(now), Answer::Found);
        }
    }

    /// [`Self::settle`] for a request, unless the answer came another way while it ran.
    fn finish(&mut self, title: &K, answer: Option<V>, now: Instant) {
        let known = self.known.get(title);
        if !known.is_some_and(|entry| matches!(entry.answer, Answer::Found(_))) {
            self.settle(title, answer, now);
        }
    }

    /// Keeps an answer that came with something else, unless `title` has one.
    pub fn learn(&mut self, title: &K, answer: V, now: Instant) {
        if self
            .known
            .get(title)
            .is_some_and(|had| matches!(had.answer, Answer::Found(_)))
        {
            return;
        }
        self.ask(title, now);
        self.queue.retain(|queued| queued != title);
        self.settle(title, Some(answer), now);
    }

    /// `to` is the title known as `from` until now: it starts with that one's answer, unless it
    /// has its own, so a card on screen isn't emptied to ask again.
    pub fn rename(&mut self, from: &K, to: &K) {
        let answered =
            |entry: &&Entry<V>| matches!(entry.answer, Answer::Found(_) | Answer::Failed(_));
        if self.known.get(to).as_ref().is_some_and(answered) {
            return;
        }
        let Some(entry) = self.known.get(from).filter(answered).cloned() else {
            return;
        };
        self.queue.retain(|queued| queued != to);
        if self.known.insert(to.clone(), entry).is_none() {
            self.order.push_back(to.clone());
        }
    }

    /// Takes a place for a title just queued, if one is free.
    fn start(&mut self) -> bool {
        let free = self.running < self.at_once;
        self.running += usize::from(free);
        free
    }
}

pub fn lock<T>(table: &Mutex<T>) -> MutexGuard<'_, T> {
    table
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Asks for `title`, which is on screen, with `fetch`; windows redraw as answers land. Whether
/// it was newly queued.
pub fn want<K, V, F>(
    table: &'static Mutex<Lookups<K, V>>,
    title: &K,
    fetch: impl Fn(K) -> F + 'static,
    cx: &mut App,
) -> bool
where
    K: Clone + Eq + Hash,
    V: Clone,
    F: Future<Output = Option<V>>,
{
    let mut held = lock(table);
    let asked = held.ask(title, Instant::now());
    let start = asked && held.start();
    drop(held);
    if start {
        cx.spawn(async move |cx| {
            let pause = |time| cx.background_executor().timer(time);
            work(table, fetch, pause, || cx.update(|cx| cx.refresh_windows())).await;
        })
        .detach();
    }
    asked
}

/// Takes turns until none are left.
async fn work<K, V, F, P>(
    table: &Mutex<Lookups<K, V>>,
    fetch: impl Fn(K) -> F,
    pause: impl Fn(Duration) -> P,
    landed: impl Fn(),
) where
    K: Clone + Eq + Hash,
    V: Clone,
    F: Future<Output = Option<V>>,
    P: Future<Output = ()>,
{
    loop {
        let turn = {
            let mut table = lock(table);
            let turn = table.turn(Instant::now());
            table.running -= usize::from(matches!(turn, Turn::Done));
            turn
        };
        match turn {
            Turn::Ask(title) => {
                let answer = fetch(title.clone()).await;
                lock(table).finish(&title, answer, Instant::now());
                landed();
            }
            Turn::Wait(time) => pause(time).await,
            Turn::Done => break,
        }
    }
}

#[cfg(test)]
mod tests;
