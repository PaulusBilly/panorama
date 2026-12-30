//! One lookup per video, shared by the film page and a play started from
//! Home or Search, so each joins the request already running instead of asking the addons
//! again. Lookups belong to the account and addons they were asked with: any change to either
//! forgets them all, and a late answer from a forgotten lookup is dropped.
use crate::{
    app_state::AppState,
    playback::report::{self, Answer, Lookup},
    services::{Job, Services},
};
use futures::{
    Stream, StreamExt,
    channel::mpsc::{self, UnboundedSender},
};
use gpui::{Context, Task};
use panorama_core::addons::{Episode, FailureKind, Kind, StreamGroup, StreamState, StreamsEvent};
use std::{
    collections::HashMap,
    rc::{Rc, Weak},
    sync::Arc,
    time::{Duration, Instant},
};

/// Never written to disk: links expire. This long is safe to reuse, Retry asks again.
const FRESH: Duration = Duration::from_secs(10 * 60);
/// A lookup that failed or found no addon to ask is retried after this long.
const RETRY: Duration = Duration::from_secs(15);
/// A play reuses a finished lookup only this young; a running one it always joins. Links from
/// an older one may already be expiring, and opening one is when that would show.
pub const LAUNCH_FRESH: Duration = Duration::from_secs(2 * 60);
/// Finished lookups kept at once; the oldest goes first. A running one is never dropped here.
const KEPT: usize = 24;
/// Episodes whose own streams are remembered; a long show has thousands.
const EMBEDDED: usize = 10_000;

/// Which lookup: what the addons are asked for. The kind is part of the request path.
pub type LookupKey = (Kind, String);

type Subscriber = UnboundedSender<(Weak<()>, StreamsEvent)>;

/// What the addons have answered for one video so far.
pub struct SourceLookup {
    /// The same rows every consumer holds; one that changes them copies them first.
    pub groups: Arc<Vec<StreamGroup>>,
    pub finished: bool,
    /// Every addon still to answer is late. They are still asked, so more may come.
    pub slow: bool,
    /// The lookup itself failed, as when offline.
    pub failed: bool,
    failure: Option<FailureKind>,
    /// No installed addon answers for this video, as before the account's addons arrive.
    unanswerable: bool,
    /// Opened as a film page, so it finishes on its own; one only a play is waiting on stops
    /// once that moves on.
    kept: bool,
    /// Local network route when this lookup started; a route change (VPN/WARP/Wi-Fi switch)
    /// invalidates IP-bound stream links even while the lookup is young.
    route: Option<String>,
    token: u64,
    started: Instant,
    first_answer: Option<Duration>,
    first_playable: Option<Duration>,
    took: Option<Duration>,
    /// Consumers following the lookup as it runs; dropped once it finishes.
    subscribers: Vec<Subscriber>,
    _task: Task<()>,
}

/// Sources in `group` Panorama can open.
fn playable(group: &StreamGroup) -> usize {
    match &group.state {
        StreamState::Ready(sources) => sources
            .iter()
            .filter(|source| crate::playback::source::resolve(source).is_ok())
            .count(),
        StreamState::Empty | StreamState::Failed(_) => 0,
    }
}

impl SourceLookup {
    /// How the lookup went, with the addons numbered instead of named.
    pub fn report(&self) -> Lookup {
        let answers = self
            .groups
            .iter()
            .take(report::ADDONS)
            .map(|group| match &group.state {
                StreamState::Ready(sources) => Answer::Sources {
                    found: sources.len(),
                    playable: playable(group),
                },
                StreamState::Empty => Answer::Empty,
                StreamState::Failed(kind) => Answer::Failed(*kind),
            });
        Lookup {
            started: self.started,
            first_answer: self.first_answer,
            first_playable: self.first_playable,
            finished: self.took,
            failure: self.failure,
            nobody_asked: self.unanswerable,
            answers: answers.collect(),
            more: self.groups.len().saturating_sub(report::ADDONS),
        }
    }

    /// Why nothing answered; `None` while any addon did.
    fn fault(&self) -> Option<FailureKind> {
        let faults = self.groups.iter().map(|group| match &group.state {
            StreamState::Failed(kind) => Some(*kind),
            _ => None,
        });
        self.failure
            .or_else(|| faults.collect::<Option<Vec<_>>>()?.first().copied())
    }

    fn retry_soon(&self) -> bool {
        self.failed
            || self.unanswerable
            || (self.finished
                && !self.groups.is_empty()
                && self
                    .groups
                    .iter()
                    .all(|g| matches!(g.state, StreamState::Failed(_))))
    }
}

#[derive(Default)]
pub struct SourceLookups {
    films: HashMap<LookupKey, SourceLookup>,
    /// Identifies each lookup started, so a replaced one's late answers are recognised.
    tokens: u64,
    /// Streams that came inside an episode's metadata, keyed by title kind and video id. They
    /// join whatever the addons answer for it, and go with everything else when the account or
    /// addons change.
    embedded: HashMap<LookupKey, Arc<StreamGroup>>,
    // Play may still be waiting for metadata when an old answer is already queued.
    generation: Rc<()>,
}

impl SourceLookups {
    pub fn get(&self, kind: Kind, id: &str) -> Option<&SourceLookup> {
        self.films.get(&(kind, id.to_owned()))
    }

    /// The lookup for `id` under `kind`, else under any kind: a title's own type can differ
    /// from the one the card that opened its page asked with.
    pub fn for_video(&self, kind: Kind, id: &str) -> Option<&SourceLookup> {
        self.get(kind, id).or_else(|| {
            self.films
                .iter()
                .find(|((_, video), _)| video == id)
                .map(|(_, lookup)| lookup)
        })
    }

    /// Whether the lookup under `key` can be reused: one running on the same route is joined, a
    /// finished one is reused for `ttl` on the same route, or briefly if it failed or found no
    /// addon to ask.
    fn fresh(&self, key: &LookupKey, now: Instant, ttl: Duration, route: Option<&str>) -> bool {
        self.films.get(key).is_some_and(|lookup| {
            lookup.route.as_deref() == route
                && (!lookup.finished
                    || now.duration_since(lookup.started)
                        < if lookup.retry_soon() { RETRY } else { ttl })
        })
    }

    /// Starts a lookup under `key` with `start` unless a reusable one exists on the same route,
    /// or `again` asks afresh. Consumers following a replaced lookup follow the new one. Returns
    /// whether it started one.
    #[allow(clippy::too_many_arguments)]
    fn ensure(
        &mut self,
        key: LookupKey,
        again: bool,
        ttl: Duration,
        kept: bool,
        now: Instant,
        route: Option<String>,
        start: impl FnOnce(u64) -> Task<()>,
    ) -> bool {
        if !again && self.fresh(&key, now, ttl, route.as_deref()) {
            if let Some(lookup) = self.films.get_mut(&key) {
                lookup.kept |= kept;
            }
            return false;
        }
        let carried = self
            .films
            .remove(&key)
            .map(|old| old.subscribers)
            .unwrap_or_default();
        self.begin(key, kept, carried, now, route, start);
        true
    }

    fn begin(
        &mut self,
        key: LookupKey,
        kept: bool,
        subscribers: Vec<Subscriber>,
        now: Instant,
        route: Option<String>,
        start: impl FnOnce(u64) -> Task<()>,
    ) {
        self.films
            .retain(|_, lookup| !lookup.finished || now.duration_since(lookup.started) < FRESH);
        self.tokens += 1;
        let token = self.tokens;
        let groups = match self.embedded.get(&key) {
            Some(group) => Arc::new(vec![(**group).clone()]),
            None => Arc::default(),
        };
        if !groups.is_empty() {
            for subscriber in &subscribers {
                let event = StreamsEvent::Groups(groups.clone());
                let _ = subscriber.unbounded_send((Rc::downgrade(&self.generation), event));
            }
        }
        let task = start(token);
        self.films.insert(
            key,
            SourceLookup {
                groups,
                finished: false,
                slow: false,
                failed: false,
                failure: None,
                unanswerable: false,
                kept,
                route,
                token,
                started: now,
                first_answer: None,
                first_playable: None,
                took: None,
                subscribers,
                _task: task,
            },
        );
    }

    /// Records an answer from the lookup `token` and passes it to its consumers. False when
    /// that lookup has since been replaced or forgotten, so the answer must be dropped.
    fn apply(&mut self, key: &LookupKey, token: u64, mut event: StreamsEvent) -> bool {
        let Some(lookup) = self.films.get_mut(key).filter(|l| l.token == token) else {
            return false;
        };
        if let Some(group) = self.embedded.get(key) {
            match &mut event {
                StreamsEvent::Groups(groups) | StreamsEvent::Slow(groups) => {
                    insert_embedded(groups, group);
                }
                StreamsEvent::NoSources => {
                    event = StreamsEvent::Groups(Arc::new(vec![(**group).clone()]));
                }
                StreamsEvent::Failed(_) => {}
            }
        }
        lookup.subscribers.retain(|subscriber| {
            subscriber
                .unbounded_send((Rc::downgrade(&self.generation), event.clone()))
                .is_ok()
        });
        lookup.slow = matches!(event, StreamsEvent::Slow(_));
        match event {
            StreamsEvent::Groups(groups) | StreamsEvent::Slow(groups) => {
                let elapsed = lookup.started.elapsed();
                // An addon that is only late has not answered.
                let late = StreamState::Failed(FailureKind::Timeout);
                if groups
                    .iter()
                    .any(|group| !lookup.slow || group.state != late)
                {
                    lookup.first_answer.get_or_insert(elapsed);
                }
                if lookup.first_playable.is_none() && groups.iter().any(|g| playable(g) > 0) {
                    lookup.first_playable = Some(elapsed);
                }
                lookup.groups = groups;
            }
            StreamsEvent::Failed(kind) => {
                lookup.failed = true;
                lookup.failure = Some(kind);
            }
            StreamsEvent::NoSources => lookup.unanswerable = true,
        }
        true
    }

    /// Marks the lookup `token` done; its consumers' streams end. Returns why it found nothing,
    /// if every addon asked failed.
    fn finish(&mut self, key: &LookupKey, token: u64) -> Option<FailureKind> {
        let mut fault = None;
        if let Some(lookup) = self.films.get_mut(key).filter(|l| l.token == token) {
            fault = lookup.fault();
            lookup.finished = true;
            lookup.slow = false;
            lookup.took = Some(lookup.started.elapsed());
            lookup.subscribers.clear();
            if self.films.len() > KEPT {
                let finished = self.films.iter().filter(|(_, l)| l.finished);
                if finished.clone().count() > KEPT
                    && let Some((oldest, _)) = finished.min_by_key(|(_, l)| l.started)
                {
                    self.films.remove(&oldest.clone());
                }
            }
        }
        fault
    }

    /// Follows the lookup under `key`: what it has so far, then each later answer. The stream
    /// ends when the lookup finishes, at once if it already has.
    fn subscribe(
        &mut self,
        key: &LookupKey,
    ) -> Option<impl Stream<Item = StreamsEvent> + Unpin + use<>> {
        let lookup = self.films.get_mut(key)?;
        let (sender, receiver) = mpsc::unbounded();
        let replay = |event| sender.unbounded_send((Rc::downgrade(&self.generation), event));
        if lookup.slow {
            let _ = replay(StreamsEvent::Slow(lookup.groups.clone()));
        } else if !lookup.groups.is_empty() {
            let _ = replay(StreamsEvent::Groups(lookup.groups.clone()));
        }
        if let Some(kind) = lookup.failure {
            let _ = replay(StreamsEvent::Failed(kind));
        }
        if lookup.unanswerable {
            let _ = replay(StreamsEvent::NoSources);
        }
        if !lookup.finished {
            lookup.subscribers.push(sender);
        }
        Some(receiver.filter_map(|(generation, event)| {
            std::future::ready(generation.upgrade().map(|_| event))
        }))
    }

    /// Takes the streams `episodes` carry. A lookup already running or finished for one of them
    /// gains its group at once, since cached details arrive without any. Returns whether any did.
    fn embed(&mut self, kind: Kind, episodes: &[Episode]) -> bool {
        let mut joined = false;
        for episode in episodes {
            let Some(group) = &episode.streams else {
                continue;
            };
            let key = (kind, episode.id.clone());
            if self.embedded.len() >= EMBEDDED && !self.embedded.contains_key(&key) {
                self.embedded.retain(|k, _| self.films.contains_key(k));
                if self.embedded.len() >= EMBEDDED {
                    self.embedded.clear();
                }
            }
            let old = self.embedded.insert(key.clone(), group.clone());
            if old.as_ref() == Some(group) {
                continue;
            }
            if let Some(lookup) = self.films.get_mut(&key) {
                if let Some(old) = &old {
                    Arc::make_mut(&mut lookup.groups).retain(|group| group != &**old);
                }
                insert_embedded(&mut lookup.groups, group);
                lookup.unanswerable = false;
                let event = if lookup.slow {
                    StreamsEvent::Slow(lookup.groups.clone())
                } else {
                    StreamsEvent::Groups(lookup.groups.clone())
                };
                for subscriber in &lookup.subscribers {
                    let sent = (Rc::downgrade(&self.generation), event.clone());
                    let _ = subscriber.unbounded_send(sent);
                }
                joined = true;
            }
        }
        joined
    }

    /// Forgets a lookup whose addons are late, so asking again starts over instead of joining it.
    pub fn give_up_on(&mut self, kind: Kind, id: &str) {
        self.films
            .retain(|(asked, video), lookup| !(lookup.slow && *asked == kind && video == id));
    }

    /// Stops running lookups that nothing waits for any more: started only for a hover, or for
    /// a play whose consumers have all gone.
    pub fn release(&mut self) {
        self.films.retain(|_, lookup| {
            lookup.kept
                || lookup.finished
                || lookup
                    .subscribers
                    .iter()
                    .any(|subscriber| !subscriber.is_closed())
        });
    }

    /// Forgets every lookup, stopping those still running: the account or its addons changed.
    /// Returns the consumers still waiting, told to discard what they had, to follow a fresh
    /// lookup under the same key.
    fn invalidate(&mut self) -> Vec<(LookupKey, Vec<Subscriber>)> {
        self.generation = Rc::new(());
        self.embedded.clear();
        self.films
            .drain()
            .filter_map(|(key, lookup)| {
                let waiting = lookup
                    .subscribers
                    .into_iter()
                    .filter(|subscriber| {
                        subscriber
                            .unbounded_send((
                                Rc::downgrade(&self.generation),
                                StreamsEvent::Groups(Arc::default()),
                            ))
                            .is_ok()
                    })
                    .collect::<Vec<_>>();
                (!waiting.is_empty()).then_some((key, waiting))
            })
            .collect()
    }
}

/// Puts an episode's own streams ahead of the addons' answers, but behind the link the last play
/// used, which keeps its place at the front.
fn insert_embedded(groups: &mut Arc<Vec<StreamGroup>>, embedded: &StreamGroup) {
    let saved = |group: &StreamGroup| group.name == crate::playback::selection::SAVED_GROUP;
    let at = usize::from(groups.first().is_some_and(saved));
    Arc::make_mut(groups).insert(at, embedded.clone());
}

/// How a fixture run answers, so captures can hold the page or show no sources.
#[derive(Clone, Copy, Default)]
pub struct FixtureSources {
    pub hold: bool,
    pub none: bool,
    /// A full list, for the Sources sheet.
    pub many: bool,
}

impl AppState {
    /// The film page's lookup: reuses a fresh or running one unless `again` forces a new ask.
    pub fn open_sources(
        &mut self,
        kind: Kind,
        id: &str,
        again: bool,
        fixture: FixtureSources,
        cx: &mut Context<Self>,
    ) {
        let key = (kind, id.to_owned());
        self.sources.prefetch.settle(Some(id));
        self.sources.streams_for = Some(key.clone());
        self.start_sources(key, again, FRESH, true, fixture, cx);
        self.sources.streams = None;
        if let Some(lookup) = self
            .sources
            .lookups
            .get(kind, id)
            .filter(|l| !l.groups.is_empty())
        {
            self.sources.streams = Some((id.to_owned(), lookup.groups.clone()));
        }
    }

    /// Takes the streams a title's metadata carries for its episodes, once its details arrive.
    pub fn embed_sources(&mut self, kind: Kind, episodes: &[Episode], cx: &mut Context<Self>) {
        if !self.sources.lookups.embed(kind, episodes) {
            return;
        }
        if let Some((kind, id)) = &self.sources.streams_for
            && let Some(lookup) = self.sources.lookups.get(*kind, id)
        {
            self.sources.streams = Some((id.clone(), lookup.groups.clone()));
        }
        cx.notify();
    }

    /// A clicked film's, before its page mounts. For a show it is the episode Continue Watching
    /// stands at, else its first when the card lists them; otherwise the page asks once it knows.
    pub fn prefetch_sources(
        &mut self,
        film: &panorama_core::addons::FilmDetails,
        cx: &mut Context<Self>,
    ) {
        let cards = self.continue_watching.read(cx).cards();
        let continued = continued_at(&cards, film);
        let Some(id) = opening_id(film, continued) else {
            return;
        };
        let key = (film.kind, id.to_owned());
        self.start_sources(key, false, FRESH, true, FixtureSources::default(), cx);
    }

    /// The episode after the one playing, asked for while that one closes so Up Next opens at
    /// once, as Stremio and Nuvio do. A play joins it while it runs or is young enough.
    pub fn prefetch_episode(&mut self, kind: Kind, video_id: &str, cx: &mut Context<Self>) {
        let key = (kind, video_id.to_owned());
        self.start_sources(key, false, FRESH, true, FixtureSources::default(), cx);
    }

    /// Joins or starts the lookup a play waits on, and follows it. `None` without services.
    pub(crate) fn follow_sources(
        &mut self,
        kind: Kind,
        video_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<impl Stream<Item = StreamsEvent> + Unpin + use<>> {
        let key = (kind, video_id.to_owned());
        let fixture = FixtureSources::default();
        self.start_sources(key.clone(), false, LAUNCH_FRESH, false, fixture, cx);
        self.sources.lookups.subscribe(&key)
    }

    /// The account or its addons changed: no earlier answer may show again. A play still
    /// waiting asks afresh with the current addons; the film page asks again on its own.
    pub(crate) fn forget_sources(&mut self, cx: &mut Context<Self>) {
        self.sources.streams = None;
        self.sources.streams_for = None;
        let waiting = self.sources.lookups.invalidate();
        let Some(services) = self.services.clone() else {
            return;
        };
        let now = Instant::now();
        let route = crate::playback::selection::current_route();
        for (key, subscribers) in waiting {
            let addons = self.account.installed.clone();
            let (services, task_key) = (services.clone(), key.clone());
            let fixture = FixtureSources::default();
            let class = services
                .network
                .class(panorama_core::net::Priority::Selected);
            let task_route = route.clone();
            self.sources
                .lookups
                .begin(key, false, subscribers, now, route.clone(), |token| {
                    lookup_task(
                        services, addons, task_key, token, fixture, class, true, task_route, cx,
                    )
                });
        }
    }

    fn start_sources(
        &mut self,
        key: LookupKey,
        again: bool,
        ttl: Duration,
        kept: bool,
        fixture: FixtureSources,
        cx: &mut Context<Self>,
    ) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let class = services
            .network
            .class(panorama_core::net::Priority::Selected);
        let addons = self.account.installed.clone();
        let task_key = key.clone();
        let route = crate::playback::selection::current_route();
        let task_route = route.clone();
        let started =
            self.sources
                .lookups
                .ensure(key, again, ttl, kept, Instant::now(), route, |token| {
                    lookup_task(
                        services, addons, task_key, token, fixture, class, !again, task_route, cx,
                    )
                });
        if started {
            cx.notify();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn lookup_task(
    services: Arc<Services>,
    addons: Arc<[panorama_core::stremio::Descriptor]>,
    key: LookupKey,
    token: u64,
    fixture: FixtureSources,
    class: panorama_core::net::Class,
    pin: bool,
    route: Option<String>,
    cx: &mut Context<AppState>,
) -> Task<()> {
    let (sender, mut receiver) = mpsc::unbounded();
    let (kind, id) = key.clone();
    let job = Job(services.runtime.clone().spawn({
        async move {
            if fixture.hold {
                std::future::pending::<()>().await;
            } else if let Some(client) = &services.addons {
                // The link the last play used, while it is young and on the same route, answers
                // first and stays first, so a resume starts at once and every answer after keeps
                // the same positions. An explicit refresh skips it so stale links never return.
                let pinned = pin
                    .then(|| services.last_source(&id))
                    .flatten()
                    .and_then(|last| last.pinned(crate::services::now_ms(), route.as_deref()));
                if let Some(pinned) = &pinned
                    && sender
                        .unbounded_send(StreamsEvent::Groups(Arc::new(vec![pinned.clone()])))
                        .is_err()
                {
                    return;
                }
                let mut events = client.at(class).streams(&addons, kind, &id);
                while let Some(mut event) = events.next().await {
                    if let (
                        Some(pinned),
                        StreamsEvent::Groups(groups) | StreamsEvent::Slow(groups),
                    ) = (&pinned, &mut event)
                    {
                        Arc::make_mut(groups).insert(0, pinned.clone());
                    }
                    if sender.unbounded_send(event).is_err() {
                        break;
                    }
                }
            } else {
                let _ = sender.unbounded_send(if fixture.many {
                    StreamsEvent::Groups(Arc::new(crate::fixtures::film_groups()))
                } else {
                    crate::fixtures::streams(fixture.none)
                });
            }
        }
    }));
    cx.spawn(async move |state, cx| {
        let _job = job;
        while let Some(event) = receiver.next().await {
            let current = state.update(cx, |state, cx| {
                if !state.sources.lookups.apply(&key, token, event) {
                    return false;
                }
                if state.sources.streams_for.as_ref() == Some(&key)
                    && let Some(lookup) = state.sources.lookups.films.get(&key)
                {
                    state.sources.streams = Some((key.1.clone(), lookup.groups.clone()));
                }
                cx.notify();
                true
            });
            if !matches!(current, Ok(true)) {
                return;
            }
        }
        let _ = state.update(cx, |state, cx| {
            if let Some(kind) = state.sources.lookups.finish(&key, token)
                && let Some(failure) = crate::error_reporting::Failure::lookup(kind)
                && let Some(services) = &state.services
            {
                services.error_reporting.failure(failure);
            }
            cx.notify();
        });
    })
}

/// The episode Continue Watching has `film` at. Ids are only unique within a kind.
fn continued_at<'a>(
    cards: &'a [crate::continue_watching::ContinueCard],
    film: &panorama_core::addons::FilmDetails,
) -> Option<&'a str> {
    let card = cards
        .iter()
        .find(|card| card.film.kind == film.kind && card.film.id == film.id)?;
    card.resume.video_id.as_deref()
}

/// What opening `film`'s page will most likely ask sources for: the title itself, or for a show
/// the episode it is `continued` at, else its first.
fn opening_id<'a>(
    film: &'a panorama_core::addons::FilmDetails,
    continued: Option<&'a str>,
) -> Option<&'a str> {
    match film.kind {
        Kind::Series | Kind::Anime => {
            continued.or_else(|| film.episodes.first().map(|episode| episode.id.as_str()))
        }
        Kind::Movie | Kind::Library | Kind::Other => Some(&film.id),
    }
}

#[cfg(test)]
mod tests;
