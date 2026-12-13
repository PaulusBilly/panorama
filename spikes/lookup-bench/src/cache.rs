//! The current source lookup cache's contract, and a hybrid that meets it with the finished
//! results in another store. Running lookups need progressive delivery, which Moka doesn't
//! have, so the hybrid keeps them in its own map and moves each into the store when it ends.
use std::{
    cell::Cell,
    collections::HashMap,
    pin::Pin,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use futures::{
    Stream, StreamExt,
    channel::mpsc::{self, UnboundedSender},
};

use crate::{
    Task,
    addons::{FailureKind, StreamGroup, StreamState, StreamsEvent},
    source_lookup::{
        LookupKey,
        access::{CAPACITY, FAILED_TTL, PAGE_TTL},
    },
};

/// `StreamsEvent` with the groups behind an `Arc`.
#[derive(Clone, Debug, PartialEq)]
pub enum Shared {
    Groups(Arc<Vec<StreamGroup>>),
    NoSources,
    Failed(FailureKind),
}

pub type Follow = Pin<Box<dyn Stream<Item = Shared>>>;

pub trait Lookups: Default + 'static {
    const NAME: &'static str;
    /// Starts a lookup unless one can be reused. Returns whether it did.
    fn ensure(
        &mut self,
        key: &LookupKey,
        again: bool,
        ttl: Duration,
        kept: bool,
        start: impl FnOnce(u64) -> Task<()>,
    ) -> bool;
    /// False when the lookup `token` was replaced or forgotten.
    fn apply(&mut self, key: &LookupKey, token: u64, event: StreamsEvent) -> bool;
    fn finish(&mut self, key: &LookupKey, token: u64);
    /// What is known so far, then each later answer. Ends with the lookup.
    fn follow(&mut self, key: &LookupKey) -> Option<Follow>;
    /// What the film page reads.
    fn groups(&self, key: &LookupKey) -> Option<Arc<Vec<StreamGroup>>>;
    /// Stops lookups only a departed play waited on.
    fn release(&mut self);
    /// The account changed: forgets everything and restarts lookups still followed.
    fn invalidate(&mut self, start: impl FnMut(&LookupKey, u64) -> Task<()>);
}

/// A finished lookup.
#[derive(Clone)]
pub struct Finished {
    last: Vec<Shared>,
    started: Instant,
    retry_soon: bool,
}

impl Finished {
    fn ttl(&self) -> Duration {
        if self.retry_soon {
            FAILED_TTL
        } else {
            PAGE_TTL
        }
    }
    fn groups(&self) -> Arc<Vec<StreamGroup>> {
        let groups = self.last.iter().find_map(|event| match event {
            Shared::Groups(groups) => Some(Arc::clone(groups)),
            _ => None,
        });
        groups.unwrap_or_default()
    }
}

/// Where the hybrid keeps finished lookups.
pub trait Store: Default + 'static {
    const NAME: &'static str;
    fn get(&self, key: &LookupKey) -> Option<Finished>;
    fn insert(&mut self, key: LookupKey, finished: Finished);
    fn remove(&mut self, key: &LookupKey);
    fn clear(&mut self);
}

struct Expiry;

impl moka::Expiry<LookupKey, Finished> for Expiry {
    fn expire_after_create(
        &self,
        _: &LookupKey,
        value: &Finished,
        now: Instant,
    ) -> Option<Duration> {
        let age = now.saturating_duration_since(value.started);
        Some(value.ttl().saturating_sub(age))
    }
}

pub struct MokaStore<const LRU: bool>(pub moka::sync::Cache<LookupKey, Finished>);

impl<const LRU: bool> Default for MokaStore<LRU> {
    fn default() -> Self {
        let policy = if LRU {
            moka::policy::EvictionPolicy::lru()
        } else {
            moka::policy::EvictionPolicy::tiny_lfu()
        };
        Self(
            moka::sync::Cache::builder()
                .max_capacity(CAPACITY as u64)
                .eviction_policy(policy)
                .expire_after(Expiry)
                .build(),
        )
    }
}

impl<const LRU: bool> Store for MokaStore<LRU> {
    const NAME: &'static str = if LRU {
        "hybrid moka LRU"
    } else {
        "hybrid moka TinyLFU"
    };
    fn get(&self, key: &LookupKey) -> Option<Finished> {
        self.0.get(key)
    }
    fn insert(&mut self, key: LookupKey, finished: Finished) {
        self.0.insert(key, finished);
        // Moka applies its limit lazily. Doing it here keeps the bound as strict as the
        // current one and frees evicted rows at once.
        self.0.run_pending_tasks();
    }
    fn remove(&mut self, key: &LookupKey) {
        self.0.invalidate(key);
    }
    fn clear(&mut self) {
        self.0.invalidate_all();
        // The entries are unreachable now; their rows are freed by the second pass.
        self.0.run_pending_tasks();
        self.0.run_pending_tasks();
    }
}

/// The control: the same hybrid over a plain map with the current eviction rule, to separate
/// what Moka changes from what sharing the rows changes.
#[derive(Default)]
pub struct MapStore(HashMap<LookupKey, Finished>);

impl Store for MapStore {
    const NAME: &'static str = "hybrid map (control)";
    fn get(&self, key: &LookupKey) -> Option<Finished> {
        let found = self.0.get(key)?;
        (found.started.elapsed() < found.ttl()).then(|| found.clone())
    }
    fn insert(&mut self, key: LookupKey, finished: Finished) {
        self.0.insert(key, finished);
        if self.0.len() > CAPACITY {
            let oldest = self.0.iter().min_by_key(|(_, f)| f.started);
            let oldest = oldest.map(|(key, _)| key.clone());
            self.0.remove(&oldest.unwrap());
        }
    }
    fn remove(&mut self, key: &LookupKey) {
        self.0.remove(key);
    }
    fn clear(&mut self) {
        self.0.clear();
    }
}

struct Running {
    groups: Arc<Vec<StreamGroup>>,
    other: Option<Shared>,
    kept: bool,
    token: u64,
    started: Instant,
    followers: Vec<UnboundedSender<(u64, Shared)>>,
    _task: Task<()>,
}

impl Running {
    fn events(&self) -> Vec<Shared> {
        let groups = (!self.groups.is_empty()).then(|| Shared::Groups(Arc::clone(&self.groups)));
        groups.into_iter().chain(self.other.clone()).collect()
    }
}

pub struct Hybrid<S> {
    running: HashMap<LookupKey, Running>,
    finished: S,
    tokens: u64,
    /// Queued answers carry the generation they were sent in and are dropped once it passes.
    generation: Rc<Cell<u64>>,
}

impl<S: Store> Default for Hybrid<S> {
    fn default() -> Self {
        Self {
            running: HashMap::new(),
            finished: S::default(),
            tokens: 0,
            generation: Rc::default(),
        }
    }
}

impl<S: Store> Hybrid<S> {
    fn begin(
        &mut self,
        key: LookupKey,
        kept: bool,
        followers: Vec<UnboundedSender<(u64, Shared)>>,
        start: impl FnOnce(u64) -> Task<()>,
    ) {
        self.tokens += 1;
        let token = self.tokens;
        let running = Running {
            groups: Arc::default(),
            other: None,
            kept,
            token,
            started: Instant::now(),
            followers,
            _task: start(token),
        };
        self.running.insert(key, running);
    }
}

impl<S: Store> Lookups for Hybrid<S> {
    const NAME: &'static str = S::NAME;

    fn ensure(
        &mut self,
        key: &LookupKey,
        again: bool,
        ttl: Duration,
        kept: bool,
        start: impl FnOnce(u64) -> Task<()>,
    ) -> bool {
        if !again {
            if let Some(running) = self.running.get_mut(key) {
                running.kept |= kept;
                return false;
            }
            // The store enforces the longest life; a play asks for a younger result.
            let found = self.finished.get(key);
            if found.is_some_and(|f| f.started.elapsed() < ttl.min(f.ttl())) {
                return false;
            }
        }
        self.finished.remove(key);
        let old = self.running.remove(key);
        let followers = old.map(|old| old.followers).unwrap_or_default();
        self.begin(key.clone(), kept, followers, start);
        true
    }

    fn apply(&mut self, key: &LookupKey, token: u64, event: StreamsEvent) -> bool {
        let Some(running) = self.running.get_mut(key).filter(|r| r.token == token) else {
            return false;
        };
        let event = match event {
            StreamsEvent::Groups(groups) => {
                running.groups = groups;
                Shared::Groups(Arc::clone(&running.groups))
            }
            StreamsEvent::NoSources => Shared::NoSources,
            StreamsEvent::Failed(kind) => Shared::Failed(kind),
        };
        if !matches!(event, Shared::Groups(_)) {
            running.other = Some(event.clone());
        }
        let generation = self.generation.get();
        running
            .followers
            .retain(|f| f.unbounded_send((generation, event.clone())).is_ok());
        true
    }

    fn finish(&mut self, key: &LookupKey, token: u64) {
        if self.running.get(key).is_none_or(|r| r.token != token) {
            return;
        }
        let running = self.running.remove(key).unwrap();
        let failed = |group: &StreamGroup| matches!(group.state, StreamState::Failed(_));
        let finished = Finished {
            last: running.events(),
            started: running.started,
            retry_soon: running.other.is_some()
                || (!running.groups.is_empty() && running.groups.iter().all(failed)),
        };
        self.finished.insert(key.clone(), finished);
    }

    fn follow(&mut self, key: &LookupKey) -> Option<Follow> {
        let (sender, receiver) = mpsc::unbounded();
        let events = match self.running.get(key) {
            Some(running) => running.events(),
            None => self.finished.get(key)?.last,
        };
        for event in events {
            let _ = sender.unbounded_send((self.generation.get(), event));
        }
        if let Some(running) = self.running.get_mut(key) {
            running.followers.push(sender);
        }
        let generation = Rc::clone(&self.generation);
        Some(Box::pin(receiver.filter_map(move |(sent, event)| {
            std::future::ready((sent == generation.get()).then_some(event))
        })))
    }

    fn groups(&self, key: &LookupKey) -> Option<Arc<Vec<StreamGroup>>> {
        match self.running.get(key) {
            Some(running) => Some(Arc::clone(&running.groups)),
            None => Some(self.finished.get(key)?.groups()),
        }
    }

    fn release(&mut self) {
        self.running
            .retain(|_, r| r.kept || r.followers.iter().any(|f| !f.is_closed()));
    }

    fn invalidate(&mut self, mut start: impl FnMut(&LookupKey, u64) -> Task<()>) {
        self.generation.set(self.generation.get() + 1);
        self.finished.clear();
        let generation = self.generation.get();
        for (key, mut running) in std::mem::take(&mut self.running) {
            let nothing = (generation, Shared::Groups(Arc::default()));
            running
                .followers
                .retain(|f| f.unbounded_send(nothing.clone()).is_ok());
            if !running.followers.is_empty() {
                let again = key.clone();
                self.begin(key, false, running.followers, |token| start(&again, token));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        addons::Kind,
        payload::groups,
        source_lookup::access::{Current, PLAY_TTL},
    };

    fn key(id: &str) -> LookupKey {
        (Kind::Movie, id.to_owned())
    }

    fn start<L: Lookups>(lookups: &mut L, key: &LookupKey, again: bool, kept: bool) -> Option<u64> {
        let mut started = None;
        let ttl = if kept { PAGE_TTL } else { PLAY_TTL };
        lookups.ensure(key, again, ttl, kept, |token| {
            started = Some(token);
            Task::ready(())
        });
        started
    }

    /// Everything queued, and whether the stream ended.
    fn drain(follow: &mut Follow) -> (Vec<Shared>, bool) {
        let mut events = vec![];
        loop {
            match futures::FutureExt::now_or_never(follow.next()) {
                Some(Some(event)) => events.push(event),
                other => return (events, other.is_some()),
            }
        }
    }

    fn shared(video: &str, rows: &[usize]) -> Shared {
        Shared::Groups(Arc::new(groups(video, rows)))
    }

    fn answer(video: &str, rows: &[usize]) -> StreamsEvent {
        StreamsEvent::Groups(groups(video, rows).into())
    }

    /// One contract for the current code and every hybrid. The current code's own tests, which
    /// also cover its clock-dependent rules, run unmodified next to this.
    fn contract<L: Lookups>() {
        let film = key("tt1");

        // Hover, page and play share a running lookup; a late joiner sees partial, then final.
        let mut lookups = L::default();
        let token = start(&mut lookups, &film, false, true).unwrap();
        assert!(lookups.apply(&film, token, answer("a", &[2])));
        assert_eq!(start(&mut lookups, &film, false, false), None);
        let mut play = lookups.follow(&film).unwrap();
        assert!(lookups.apply(&film, token, answer("a", &[2, 3])));
        lookups.finish(&film, token);
        let all = vec![shared("a", &[2]), shared("a", &[2, 3])];
        assert_eq!(drain(&mut play), (all.clone(), true));
        // Finished: replayed at once, reused without another lookup.
        assert_eq!(start(&mut lookups, &film, false, false), None);
        let replay = drain(&mut lookups.follow(&film).unwrap());
        assert_eq!(replay, (all[1..].to_vec(), true));
        assert_eq!(Shared::Groups(lookups.groups(&film).unwrap()), all[1]);
        // The same id under another kind is another request.
        assert!(start(&mut lookups, &(Kind::Series, "tt1".into()), false, true).is_some());

        // Retry starts once, drops the late answer and keeps the waiting play.
        let mut lookups = L::default();
        let old = start(&mut lookups, &film, false, true).unwrap();
        let mut play = lookups.follow(&film).unwrap();
        let new = start(&mut lookups, &film, true, true).unwrap();
        assert!(!lookups.apply(&film, old, answer("old", &[1])));
        lookups.finish(&film, old);
        assert!(lookups.apply(&film, new, answer("new", &[1])));
        assert_eq!(drain(&mut play), (vec![shared("new", &[1])], false));

        // An account change drops queued, finished and late answers; a play is restarted.
        let mut lookups = L::default();
        let done = key("tt2");
        let token = start(&mut lookups, &done, false, true).unwrap();
        lookups.apply(&done, token, answer("old", &[1]));
        lookups.finish(&done, token);
        let mut queued = lookups.follow(&done).unwrap();
        let old = start(&mut lookups, &film, false, true).unwrap();
        let mut play = lookups.follow(&film).unwrap();
        lookups.apply(&film, old, answer("old", &[1]));
        let mut restarted = vec![];
        lookups.invalidate(|key, token| {
            restarted.push((key.clone(), token));
            Task::ready(())
        });
        assert_eq!(drain(&mut queued), (vec![], true));
        assert!(lookups.groups(&done).is_none());
        assert_eq!(restarted.len(), 1);
        assert_eq!(restarted[0].0, film);
        assert!(!lookups.apply(&film, old, answer("old", &[1])));
        lookups.finish(&film, old);
        assert!(lookups.apply(&film, restarted[0].1, answer("new", &[1])));
        let expected = vec![Shared::Groups(Arc::default()), shared("new", &[1])];
        assert_eq!(drain(&mut play), (expected, false));

        // A failure is replayed to late joiners and reused for now.
        let mut lookups = L::default();
        let token = start(&mut lookups, &film, false, true).unwrap();
        lookups.apply(&film, token, StreamsEvent::Failed(FailureKind::Offline));
        lookups.finish(&film, token);
        assert_eq!(start(&mut lookups, &film, false, true), None);
        let failed = vec![Shared::Failed(FailureKind::Offline)];
        assert_eq!(drain(&mut lookups.follow(&film).unwrap()), (failed, true));

        // A lookup only plays wait on stops with the last of them.
        let mut lookups = L::default();
        let hovered = key("tt3");
        start(&mut lookups, &hovered, false, true).unwrap();
        start(&mut lookups, &film, false, false).unwrap();
        let (one, two) = (lookups.follow(&film), lookups.follow(&film));
        drop(one);
        lookups.release();
        assert!(lookups.groups(&film).is_some());
        drop(two);
        lookups.release();
        assert!(lookups.groups(&film).is_none());
        assert!(lookups.groups(&hovered).is_some());

        // Finished lookups are bounded, running ones never dropped.
        let mut lookups = L::default();
        let films: Vec<_> = (0..CAPACITY + 10).map(|i| key(&format!("f{i}"))).collect();
        let tokens: Vec<_> = films
            .iter()
            .map(|film| start(&mut lookups, film, false, true).unwrap())
            .collect();
        let held = |lookups: &L| films.iter().filter(|f| lookups.groups(f).is_some()).count();
        assert_eq!(held(&lookups), CAPACITY + 10);
        for (film, token) in films.iter().zip(tokens) {
            lookups.finish(film, token);
        }
        assert_eq!(held(&lookups), CAPACITY);
    }

    #[test]
    fn current_meets_the_contract() {
        contract::<Current>();
    }

    #[test]
    fn every_hybrid_meets_the_contract() {
        contract::<Hybrid<MokaStore<false>>>();
        contract::<Hybrid<MokaStore<true>>>();
        contract::<Hybrid<MapStore>>();
    }

    /// Moka's clock can't be moved, so this backdates entries instead of waiting.
    fn ages<S: Store>() {
        let film = key("tt1");
        for (last, retry_soon, age, page, play) in [
            (shared("a", &[1]), false, 119, true, true),
            (shared("a", &[1]), false, 121, true, false),
            (shared("a", &[1]), false, 599, true, false),
            (shared("a", &[1]), false, 600, false, false),
            (Shared::NoSources, true, 14, true, true),
            (Shared::NoSources, true, 15, false, false),
        ] {
            for (ttl, reused) in [(PAGE_TTL, page), (PLAY_TTL, play)] {
                let mut lookups = Hybrid::<S>::default();
                let finished = Finished {
                    last: vec![last.clone()],
                    started: Instant::now() - Duration::from_secs(age),
                    retry_soon,
                };
                lookups.finished.insert(film.clone(), finished);
                let started = lookups.ensure(&film, false, ttl, true, |_| Task::ready(()));
                assert_eq!(started, !reused, "{age} s, {ttl:?}");
            }
        }
    }

    #[test]
    fn hybrids_expire_like_the_current_cache() {
        ages::<MokaStore<false>>();
        ages::<MokaStore<true>>();
        ages::<MapStore>();
    }
}
