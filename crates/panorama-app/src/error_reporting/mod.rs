//! Opt-in error reports to Sentry: panics, lookups no addon answered, and plays that failed
//! once nothing was left to try. Timing of a few plays is a second, separate opt-in.
//!
//! Off until the user turns it on, and then for this computer only. While it is off no client,
//! queue or connection exists. Turning it off drops what is waiting instead of sending it.
//!
//! [`event`] builds reports from numbers, enums and `&'static str` only, and [`queue`] refuses
//! any field that isn't on its list. Native crashes are not collected.
mod event;
mod panic;
mod queue;

use crate::{performance, playback::prefs};
use event::{Facts, RELEASE};
pub(crate) use event::{Failure, Feature, Timing};
pub use panic::{mark_synthetic, watch_panics};
use panorama_core::store::{Key, Store};
use queue::{Link, Queue};
use sentry::{protocol::Event, types::Dsn};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError},
    time::{Duration, Instant},
};
use tokio::runtime::Handle;

const KEY: &str = "errorReporting";
/// The same failure again within this long is counted, not sent.
const REPEAT_AFTER: Duration = Duration::from_secs(10 * 60);
/// Different failures remembered, and reports sent, before Panorama closes.
const KINDS: usize = 64;
const MAX_REPORTS: u32 = 50;
/// The share of plays timed, once the user also allows that.
const SAMPLED: f32 = 0.05;

/// What the user allowed. Anything missing or unreadable is a no.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Consent {
    pub errors: bool,
    /// Counts only together with `errors`.
    pub performance: bool,
}

impl Consent {
    fn valid(self) -> Self {
        Self {
            performance: self.performance && self.errors,
            ..self
        }
    }

    fn load(store: &Store) -> Self {
        Key::pref(KEY)
            .ok()
            .and_then(|key| store.get(&key).ok().flatten())
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .unwrap_or_default()
            .valid()
    }

    fn save(self, store: &Store) -> Result<(), ()> {
        let bytes = serde_json::to_vec(&self).map_err(|_| ())?;
        prefs::save(store, KEY, &bytes).then_some(()).ok_or(())
    }
}

/// Allowed when a play started; worthless once anything is turned off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ticket(u64);

struct Seen {
    since: Instant,
    repeats: u32,
}

#[derive(Default)]
struct Live {
    consent: Consent,
    link: Option<Link>,
    seen: HashMap<u64, Seen>,
    sent: u32,
    epoch: u64,
    /// The last "off" isn't on disk yet.
    unsaved: bool,
}

impl Live {
    /// How often this happened unreported since the last report, if it should be sent now.
    fn admit(&mut self, kind: u64, now: Instant) -> Option<u32> {
        if let Some(seen) = self.seen.get_mut(&kind)
            && now.duration_since(seen.since) < REPEAT_AFTER
        {
            seen.repeats = seen.repeats.saturating_add(1);
            return None;
        }
        if self.sent >= MAX_REPORTS || (self.seen.len() >= KINDS && !self.seen.contains_key(&kind))
        {
            return None;
        }
        self.sent += 1;
        self.seen
            .insert(
                kind,
                Seen {
                    since: now,
                    repeats: 0,
                },
            )
            .map_or(Some(0), |before| Some(before.repeats))
    }
}

#[derive(Default)]
struct Inner {
    /// Whether the switch can be turned on; also true in previews, which never send.
    available: bool,
    target: Option<(Dsn, Handle)>,
    performance: performance::Current,
    live: Mutex<Live>,
    /// Held across a whole change of consent, so two can't interleave.
    changing: Mutex<()>,
}

/// Shared by everything that reports. The default has nowhere to send and stays off.
#[derive(Clone, Default)]
pub struct Reporting(Arc<Inner>);

/// What became of the reports sent so far, for the delivery check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub settled: bool,
    pub accepted: usize,
    pub failed: usize,
}

impl Reporting {
    /// Reads the saved choice and follows it. Blocking.
    pub fn start(runtime: Handle, store: &Store, performance: performance::Current) -> Self {
        let this = Self::to(configured(), runtime, performance);
        this.apply(Consent::load(store));
        panic::follow(&this);
        this
    }

    fn to(dsn: Option<Dsn>, runtime: Handle, performance: performance::Current) -> Self {
        Self(Arc::new(Inner {
            available: dsn.is_some(),
            target: dsn.map(|dsn| (dsn, runtime)),
            performance,
            ..Default::default()
        }))
    }

    /// For fixtures: the switches work in a build that could report, and nothing is ever sent.
    pub fn preview() -> Self {
        Self(Arc::new(Inner {
            available: configured().is_some(),
            ..Default::default()
        }))
    }

    /// Whether this build knows where to send.
    pub fn available(&self) -> bool {
        self.0.available
    }

    fn live(&self) -> MutexGuard<'_, Live> {
        self.0.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn consent(&self) -> Consent {
        self.live().consent
    }

    /// Something was turned off, but the saved choice may still say otherwise.
    pub fn unsaved(&self) -> bool {
        self.live().unsaved
    }

    /// The choice after the performance switch is used: off again while turning it off is yet to
    /// be saved.
    pub(crate) fn performance_toggled(&self) -> Consent {
        let live = self.live();
        Consent {
            performance: !(live.consent.performance || live.unsaved),
            ..live.consent
        }
    }

    /// Follows and saves a new choice. Less takes effect before it is saved, more only after.
    /// Blocking.
    pub(crate) fn set(&self, store: Option<&Store>, next: Consent) -> Result<(), ()> {
        self.change(next, |next| store.map_or(Ok(()), |store| next.save(store)))
    }

    fn change(
        &self,
        next: Consent,
        save: impl FnOnce(Consent) -> Result<(), ()>,
    ) -> Result<(), ()> {
        let _changing = self
            .0
            .changing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let next = next.valid();
        let before = self.consent();
        let kept = Consent {
            errors: before.errors && next.errors,
            performance: before.performance && next.performance,
        };
        self.apply(kept);
        let saved = save(next);
        {
            // Still unsaved when another try fails, though that one had nothing left to turn off.
            let mut live = self.live();
            live.unsaved = saved.is_err() && (kept != before || live.unsaved);
        }
        saved?;
        self.apply(next);
        Ok(())
    }

    fn apply(&self, next: Consent) {
        let next = if self.available() {
            next
        } else {
            Consent::default()
        };
        let mut live = self.live();
        let less = (live.consent.errors && !next.errors)
            || (live.consent.performance && !next.performance);
        live.consent = next;
        let stopping = less.then(|| {
            live.epoch += 1;
            live.seen.clear();
            live.link.take()
        });
        // The lock is free while the workers stop, and nothing can reach them any more.
        drop(live);
        if let Some(link) = stopping.flatten() {
            link.stop();
        }
        if next.errors
            && self.live().link.is_none()
            && let Some((dsn, runtime)) = &self.0.target
        {
            event::prepare();
            let link = Link::open(dsn, runtime);
            let mut live = self.live();
            if live.consent.errors {
                live.link = Some(link);
            }
        }
    }

    fn facts(&self) -> Facts {
        Facts {
            tier: self.0.performance.tier(),
            synthetic: panic::synthetic(),
        }
    }

    /// Queues a report; never waits for the network.
    pub(crate) fn failure(&self, failure: Failure) {
        self.send(hash(&failure.group()), |facts, repeats| {
            failure.event(facts, repeats)
        });
    }

    fn send(&self, kind: u64, event: impl FnOnce(&Facts, u32) -> Event<'static>) -> Option<String> {
        let mut live = self.live();
        self.send_with(&mut live, kind, event)
    }

    fn send_with(
        &self,
        live: &mut Live,
        kind: u64,
        event: impl FnOnce(&Facts, u32) -> Event<'static>,
    ) -> Option<String> {
        live.link.as_ref()?;
        let repeats = live.admit(kind, Instant::now())?;
        let event = event(&self.facts(), repeats);
        let id = live.link.as_ref()?.client.capture_event(event, None);
        Some(id.simple().to_string())
    }

    /// Sends a panic ahead of everything else; `wait` holds this thread until it is out, as
    /// the process may be about to end. Takes no lock the panicking thread may hold.
    fn panicked(&self, place: u64, wait: bool) {
        let queue: Option<Arc<Queue>> = (|| {
            let mut live = self.try_live()?;
            self.send_with(&mut live, place, |facts, repeats| {
                event::panic(event::frames(), facts, repeats)
            })?;
            Some(live.link.as_ref()?.queue.clone())
        })();
        if wait && let Some(queue) = queue {
            queue.settle_urgent(Duration::from_secs(2));
        }
    }

    fn try_live(&self) -> Option<MutexGuard<'_, Live>> {
        for _ in 0..20 {
            match self.0.live.try_lock() {
                Ok(live) => return Some(live),
                Err(TryLockError::Poisoned(live)) => return Some(live.into_inner()),
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        None
    }

    /// Draws whether the play now starting is timed.
    pub(crate) fn ticket(&self) -> Option<Ticket> {
        let live = self.live();
        let link = live.link.as_ref()?;
        (live.consent.performance && link.client.sample_should_send(SAMPLED))
            .then_some(Ticket(live.epoch))
    }

    pub(crate) fn timing(&self, ticket: Ticket, timing: Timing) {
        let live = self.live();
        if live.consent.performance
            && ticket.0 == live.epoch
            && let Some(link) = &live.link
        {
            link.client
                .send_envelope(timing.transaction(&self.facts()).into());
        }
    }

    /// What a report holds, read back from a made-up one built like any other.
    pub fn sample(&self) -> Vec<(&'static str, String)> {
        let mut event = Failure::sample().event(&self.facts(), 0);
        event.release = Some(RELEASE.into());
        event::describe(&event)
    }

    /// Sends one synthetic failure. Only the local listener also exercises panic and timing.
    pub fn check(dsn: &str, runtime: Handle, timeout: Duration) -> Option<(Vec<String>, Delivery)> {
        panic::mark_synthetic();
        let destination = usable(dsn)?;
        let local = matches!(destination.host(), "127.0.0.1" | "localhost");
        let reporting = Self::to(Some(destination), runtime, Default::default());
        reporting.apply(Consent {
            errors: true,
            performance: local,
        });
        let failure = Failure::sample();
        let mut ids = vec![reporting.send(hash(&failure.group()), |facts, repeats| {
            failure.event(facts, repeats)
        })?];
        if local {
            ids.push(reporting.send(0, |facts, repeats| {
                event::panic(event::frames(), facts, repeats)
            })?);
            let epoch = reporting.live().epoch;
            reporting.timing(Ticket(epoch), Timing::sample());
        }
        let delivery = reporting
            .live()
            .link
            .as_ref()?
            .queue
            .clone()
            .settle(timeout);
        reporting.apply(Consent::default());
        Some((ids, delivery))
    }
}

fn hash(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Where this build sends: `PANORAMA_SENTRY_DSN` at run time, else at build time. An empty one
/// at run time turns reporting off for that run.
fn configured() -> Option<Dsn> {
    let run = std::env::var("PANORAMA_SENTRY_DSN").ok();
    usable(
        run.as_deref()
            .or(option_env!("PANORAMA_SENTRY_DSN"))
            .unwrap_or_default(),
    )
}

/// HTTPS only, apart from a local capture.
fn usable(dsn: &str) -> Option<Dsn> {
    let dsn: Dsn = dsn.trim().parse().ok()?;
    let url = dsn.envelope_api_url();
    let local = url.scheme() == "http" && matches!(dsn.host(), "127.0.0.1" | "localhost");
    (url.scheme() == "https" || local).then_some(dsn)
}

#[cfg(test)]
pub(crate) mod tests;
