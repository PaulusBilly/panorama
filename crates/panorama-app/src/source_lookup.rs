//! One lookup per video, shared by the hover prefetch, the film page and a play started from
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
use panorama_core::addons::{FailureKind, Kind, StreamGroup, StreamState, StreamsEvent};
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

/// Which lookup: what the addons are asked for. The kind is part of the request path.
pub type LookupKey = (Kind, String);

type Subscriber = UnboundedSender<(Weak<()>, StreamsEvent)>;

/// What the addons have answered for one video so far.
pub struct SourceLookup {
    /// The same rows every consumer holds; one that changes them copies them first.
    pub groups: Arc<Vec<StreamGroup>>,
    pub(crate) quality: std::cell::OnceCell<crate::ticket::SourceQuality>,
    pub finished: bool,
    /// The lookup itself failed, as when offline.
    pub failed: bool,
    failure: Option<FailureKind>,
    /// No installed addon answers for this video, as before the account's addons arrive.
    unanswerable: bool,
    /// Opened as a film page, so it finishes on its own; one only a hover started or a play is
    /// waiting on stops once that moves on.
    kept: bool,
    /// Started by a hover that nothing chosen has joined yet.
    hovered: bool,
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

    /// Whether the lookup under `key` can be reused: one running is joined, a finished one is
    /// reused for `ttl`, or briefly if it failed or found no addon to ask.
    fn fresh(&self, key: &LookupKey, now: Instant, ttl: Duration) -> bool {
        self.films.get(key).is_some_and(|lookup| {
            !lookup.finished
                || now.duration_since(lookup.started)
                    < if lookup.retry_soon() { RETRY } else { ttl }
        })
    }

    /// Background lookups run one at a time: AIOStreams takes seconds and a pause costs a request.
    fn busy(&self) -> bool {
        self.films.values().any(|lookup| !lookup.finished)
    }

    /// Starts a lookup under `key` with `start` unless a reusable one exists, or `again` asks
    /// afresh. Consumers following a replaced lookup follow the new one. Returns whether it
    /// started one.
    fn ensure(
        &mut self,
        key: LookupKey,
        again: bool,
        ttl: Duration,
        kept: bool,
        now: Instant,
        start: impl FnOnce(u64) -> Task<()>,
    ) -> bool {
        if !again && self.fresh(&key, now, ttl) {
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
        self.begin(key, kept, carried, now, start);
        true
    }

    fn begin(
        &mut self,
        key: LookupKey,
        kept: bool,
        subscribers: Vec<Subscriber>,
        now: Instant,
        start: impl FnOnce(u64) -> Task<()>,
    ) {
        self.films
            .retain(|_, lookup| !lookup.finished || now.duration_since(lookup.started) < FRESH);
        self.tokens += 1;
        let token = self.tokens;
        let task = start(token);
        self.films.insert(
            key,
            SourceLookup {
                groups: Arc::default(),
                quality: Default::default(),
                finished: false,
                failed: false,
                failure: None,
                unanswerable: false,
                kept,
                hovered: false,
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
    fn apply(&mut self, key: &LookupKey, token: u64, event: StreamsEvent) -> bool {
        let Some(lookup) = self.films.get_mut(key).filter(|l| l.token == token) else {
            return false;
        };
        lookup.quality.take();
        lookup.subscribers.retain(|subscriber| {
            subscriber
                .unbounded_send((Rc::downgrade(&self.generation), event.clone()))
                .is_ok()
        });
        match event {
            StreamsEvent::Groups(groups) => {
                let elapsed = lookup.started.elapsed();
                if !groups.is_empty() {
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
            lookup.quality.take();
            lookup.finished = true;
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
        if !lookup.groups.is_empty() {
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

    /// Starts a hovered film's lookup under `key` with `start`, unless it can be reused or
    /// something chosen is being looked up. At most one hover's runs: another film's is stopped
    /// for it only if `replace`. False when that is what stands in the way.
    fn hover(
        &mut self,
        key: LookupKey,
        replace: bool,
        now: Instant,
        start: impl FnOnce(u64) -> Task<()>,
    ) -> bool {
        if self.fresh(&key, now, FRESH) {
            return true;
        }
        if !replace && self.films.values().any(|l| l.hovered && !l.finished) {
            return false;
        }
        self.films.retain(|_, l| !l.hovered || l.finished);
        if !self.busy() {
            self.ensure(key.clone(), false, FRESH, false, now, start);
            if let Some(lookup) = self.films.get_mut(&key) {
                lookup.hovered = true;
            }
        }
        true
    }

    /// The user chose `key`: a hover's lookup for it is theirs now, and one for anything else
    /// stops. Returns whether a hover's was taken over.
    fn choose(&mut self, key: &LookupKey) -> bool {
        let taken = self
            .films
            .get_mut(key)
            .is_some_and(|lookup| std::mem::take(&mut lookup.hovered));
        self.films.retain(|_, l| !l.hovered || l.finished);
        taken
    }

    /// Forgets every lookup, stopping those still running: the account or its addons changed.
    /// Returns the consumers still waiting, told to discard what they had, to follow a fresh
    /// lookup under the same key.
    fn invalidate(&mut self) -> Vec<(LookupKey, Vec<Subscriber>)> {
        self.generation = Rc::new(());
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

/// How a fixture run answers, so captures can hold the page or show no sources.
#[derive(Clone, Copy, Default)]
pub struct FixtureSources {
    pub hold: bool,
    pub none: bool,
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
        self.prefetch.settle(Some(id));
        self.streams_for = Some(key.clone());
        self.start_sources(key, again, FRESH, true, fixture, cx);
        self.streams = None;
        if let Some(lookup) = self
            .source_lookups
            .get(kind, id)
            .filter(|l| !l.groups.is_empty())
        {
            self.streams = Some((id.to_owned(), lookup.groups.clone()));
        }
    }

    /// A clicked film's, before its page mounts; a show's first episode stands in for it.
    pub fn prefetch_sources(&mut self, kind: Kind, id: &str, cx: &mut Context<Self>) {
        let key = (kind, sources_id(kind, id));
        self.start_sources(key, false, FRESH, true, FixtureSources::default(), cx);
    }

    /// A hovered film's, at the lowest priority and only while nothing chosen is being looked
    /// up. At most one runs: another film's is given up for it only if `replace`. False when
    /// that is what stands in the way.
    pub fn hover_sources(
        &mut self,
        kind: Kind,
        id: &str,
        replace: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(services) = self.services.clone() else {
            return true;
        };
        let key = (kind, sources_id(kind, id));
        let class = (services.network).class(panorama_core::net::Priority::Speculative);
        let addons = self.installed.clone();
        let (task_key, task_class) = (key.clone(), class.clone());
        let mut started = false;
        let settled = self
            .source_lookups
            .hover(key, replace, Instant::now(), |token| {
                started = true;
                let fixture = FixtureSources::default();
                lookup_task(services, addons, task_key, token, fixture, task_class, cx)
            });
        if started {
            self.hover_class = Some(class);
            cx.notify();
        }
        settled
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
        self.source_lookups.subscribe(&key)
    }

    /// The account or its addons changed: no earlier answer may show again. A play still
    /// waiting asks afresh with the current addons; the film page asks again on its own.
    pub(crate) fn forget_sources(&mut self, cx: &mut Context<Self>) {
        self.streams = None;
        self.streams_for = None;
        let waiting = self.source_lookups.invalidate();
        let Some(services) = self.services.clone() else {
            return;
        };
        let now = Instant::now();
        for (key, subscribers) in waiting {
            let addons = self.installed.clone();
            let (services, task_key) = (services.clone(), key.clone());
            let fixture = FixtureSources::default();
            let class = services
                .network
                .class(panorama_core::net::Priority::Selected);
            self.source_lookups
                .begin(key, false, subscribers, now, |token| {
                    lookup_task(services, addons, task_key, token, fixture, class, cx)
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
        if self.source_lookups.choose(&key)
            && let Some(class) = self.hover_class.take()
        {
            class.raise(panorama_core::net::Priority::Selected);
        }
        let class = services
            .network
            .class(panorama_core::net::Priority::Selected);
        let addons = self.installed.clone();
        let task_key = key.clone();
        let started = self
            .source_lookups
            .ensure(key, again, ttl, kept, Instant::now(), |token| {
                lookup_task(services, addons, task_key, token, fixture, class, cx)
            });
        if started {
            cx.notify();
        }
    }
}

fn lookup_task(
    services: Arc<Services>,
    addons: Vec<panorama_core::stremio::Descriptor>,
    key: LookupKey,
    token: u64,
    fixture: FixtureSources,
    class: panorama_core::net::Class,
    cx: &mut Context<AppState>,
) -> Task<()> {
    let (sender, mut receiver) = mpsc::unbounded();
    let (kind, id) = key.clone();
    let job = Job(services.runtime.clone().spawn({
        async move {
            if fixture.hold {
                std::future::pending::<()>().await;
            } else if let Some(client) = &services.addons {
                let mut events = client.at(class).streams(&addons, kind, &id);
                while let Some(event) = events.next().await {
                    if sender.unbounded_send(event).is_err() {
                        break;
                    }
                }
            } else {
                let _ = sender.unbounded_send(crate::fixtures::streams(fixture.none));
            }
        }
    }));
    cx.spawn(async move |state, cx| {
        let _job = job;
        while let Some(event) = receiver.next().await {
            let current = state.update(cx, |state, cx| {
                if !state.source_lookups.apply(&key, token, event) {
                    return false;
                }
                if state.streams_for.as_ref() == Some(&key)
                    && let Some(lookup) = state.source_lookups.films.get(&key)
                {
                    state.streams = Some((key.1.clone(), lookup.groups.clone()));
                }
                cx.notify();
                true
            });
            if !matches!(current, Ok(true)) {
                return;
            }
        }
        let _ = state.update(cx, |state, cx| {
            if let Some(kind) = state.source_lookups.finish(&key, token)
                && let Some(failure) = crate::error_reporting::Failure::lookup(kind)
                && let Some(services) = &state.services
            {
                services.error_reporting.failure(failure);
            }
            cx.notify();
        });
    })
}

/// The id whose sources speak for a card: a film's own, or a show's first episode.
// ponytail: S1E1 in the Cinemeta id form; shows under other id schemes simply find no quality.
pub fn sources_id(kind: Kind, id: &str) -> String {
    if kind == Kind::Movie {
        id.to_owned()
    } else {
        format!("{id}:1:1")
    }
}

#[cfg(test)]
mod tests;
