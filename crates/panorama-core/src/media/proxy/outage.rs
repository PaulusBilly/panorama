//! Waiting out an outage: a session that has played keeps asking instead of failing.

use super::{
    MediaProxyEvent,
    session::{Session, cancelled},
};
use crate::media::{MediaError, fetch::MediaSource, lock};
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

/// Longest wait between tries once a transfer is past its usual give-up point.
const MAX_PAUSE: Duration = Duration::from_secs(30);
/// The same while a reader is out of bytes: a connection that returns is picked up soon.
const STARVED_PAUSE: Duration = Duration::from_secs(10);
/// How often a wait looks at whether a reader has come to need its chunk.
const LOOK_AGAIN: Duration = Duration::from_secs(1);
/// Least time between link refreshes while the connection is down.
const REFRESH_EVERY: Duration = Duration::from_secs(60);
/// How long a refresh counts toward the limit on link refreshes, as in `reresolve`.
const REFRESH_KEPT: Duration = Duration::from_secs(600);
/// Most links one refresh tries.
pub const MAX_CANDIDATES: usize = 5;
/// Longest a link refresh takes, from asking for links to comparing what they lead to. Every
/// transfer that needs the fresh link waits behind it.
pub(super) const REFRESH_LIMIT: Duration = Duration::from_secs(30);
/// The time one link gets of what is left until `deadline`. One that hangs leaves half to those
/// after it.
pub(super) fn share(deadline: Instant, last: bool) -> Duration {
    let left = deadline.saturating_duration_since(Instant::now());
    if last { left } else { left / 2 }
}

/// Failed tries in a row before the player is told the connection is being re-established.
const RECONNECT_AFTER: u32 = 2;

/// Whether the host refuses the link the session has, a fresh one included.
#[derive(Default)]
pub(super) struct Refusals {
    since: Option<Instant>,
    cleared: u64,
}
impl Refusals {
    /// Since when, with no byte, other link or outage in between.
    pub(super) fn since(&self) -> Option<Instant> {
        self.since
    }
    /// Identifies this moment, for [`Self::add`] to tell whether a refusal seen now still counts.
    pub(super) fn seen(&self) -> u64 {
        self.cleared
    }
    /// Counts a refusal from the moment `seen`, unless something cleared them since.
    pub(super) fn add(&mut self, seen: u64) {
        if self.cleared == seen {
            self.since.get_or_insert_with(Instant::now);
        }
    }
    pub(super) fn clear(&mut self) {
        self.since = None;
        self.cleared += 1;
    }
}

/// A transfer the player waits on that keeps failing, counted in `State::troubled` until it
/// delivers, ends or is dropped.
pub(super) struct Troubled<'a> {
    session: &'a Session,
    marked: bool,
}

impl<'a> Troubled<'a> {
    pub(super) fn new(session: &'a Session) -> Self {
        Self {
            session,
            marked: false,
        }
    }
    fn mark(&mut self) {
        if self.marked {
            return;
        }
        self.marked = true;
        let first = {
            let mut state = lock(&self.session.state);
            state.troubled += 1;
            let first = state.troubled == 1;
            if first {
                state.troubled_since = Some(Instant::now());
            }
            first
        };
        if first {
            self.session.emit(MediaProxyEvent::Reconnecting);
        }
    }
    /// Bytes arrived, or the transfer ended.
    pub(super) fn clear(&mut self) {
        if !self.marked {
            return;
        }
        self.marked = false;
        let recovered = {
            let mut state = lock(&self.session.state);
            state.troubled = state.troubled.saturating_sub(1);
            if state.troubled == 0 {
                state.troubled_since.take()
            } else {
                None
            }
        };
        if let Some(since) = recovered {
            self.session.emit(MediaProxyEvent::Reconnected {
                ms: since.elapsed().as_millis().min(u64::MAX as u128) as u64,
            });
        }
    }
}
impl Drop for Troubled<'_> {
    fn drop(&mut self) {
        self.clear();
    }
}

impl Session {
    /// Accounts for `bytes` just read from upstream.
    pub(super) fn received(&self, bytes: usize) {
        // A body may end with an empty part, which says nothing.
        if bytes == 0 {
            return;
        }
        let mut state = lock(&self.state);
        let now = Instant::now();
        state.forget_old_samples(now);
        state.samples.push_back((now, bytes));
        state.refusals.clear();
    }

    /// Whether `error` only pauses this session rather than ending it. Once the film has
    /// played, everything is waited out but proof that the bytes are another file's: a login
    /// page in the way, an answer for the wrong range or a name that stops resolving all pass.
    /// The film stays open while the proxy asks again, with a fresh link now and then. A source
    /// that never played fails as before, so another can be tried, even one that answered the
    /// player's first reads and then stopped.
    pub(super) fn outlasts(&self, error: &MediaError) -> bool {
        lock(&self.state).played && *error != MediaError::Closed && !error.other_file()
    }

    /// Waits until the host may be asked for chunk `index` again. A pause this session chose
    /// itself is cut to [`STARVED_PAUSE`] while a reader is out of bytes, and one the host asked
    /// for is shown to the player when it is longer than that, until a seek takes the reader
    /// elsewhere.
    pub(super) async fn cooldown_for(
        &self,
        index: u64,
        trouble: &mut Troubled<'_>,
    ) -> Result<(), MediaError> {
        loop {
            let now = Instant::now();
            let (needed, starved, until) = {
                let mut state = lock(&self.state);
                let needed = state.needs(index);
                let starved = state.played && needed;
                if starved {
                    let soon = state.paused_at + STARVED_PAUSE;
                    state.paused_until = state.paused_until.min(soon.max(state.host_until));
                }
                (needed, starved, state.paused_until)
            };
            if !needed {
                trouble.clear();
            }
            if self.stopped() {
                return Err(MediaError::Closed);
            }
            if now >= until {
                return Ok(());
            }
            if starved && until - now > STARVED_PAUSE {
                trouble.mark();
            }
            tokio::select! {
                _ = cancelled(self.stop_signal.subscribe()) => return Err(MediaError::Closed),
                _ = tokio::time::sleep_until(until.min(now + LOOK_AGAIN)) => {}
            }
        }
    }

    /// A try on chunk `index` failed. Returns whether the transfer goes on past its usual
    /// limit, and tells the player once a chunk it waits on has failed a few times.
    pub(super) fn troubled(
        &self,
        trouble: &mut Troubled<'_>,
        index: u64,
        attempt: u32,
        error: &MediaError,
    ) -> bool {
        let outlasts = self.outlasts(error);
        if outlasts && attempt >= RECONNECT_AFTER && self.needed(index) {
            trouble.mark();
        }
        outlasts
    }

    /// The wait between tries once a transfer is past its usual give-up point: a fresh link
    /// is asked for in the background, then 4, 8, 16 and 30 seconds, and 30 from there on, but
    /// never more than 10 while a reader is out of bytes. Time a host that is backing the
    /// transfer off already waits in `cooldown_for` counts. A transfer whose chunk is no longer
    /// wanted, after a seek, stops waiting with it.
    pub(super) async fn wait_out(
        self: &Arc<Self>,
        index: u64,
        attempt: u32,
        generation: u64,
        dropped: tokio::sync::watch::Receiver<bool>,
    ) -> Result<(), MediaError> {
        self.refresh_link(generation);
        let cooling = lock(&self.state)
            .paused_until
            .saturating_duration_since(Instant::now());
        let pause = (Duration::from_secs(4) * 2_u32.pow(attempt.saturating_sub(6).min(3)))
            .min(MAX_PAUSE)
            .saturating_sub(cooling);
        let began = Instant::now();
        let waiting = async {
            loop {
                let longest = if self.needed(index) {
                    STARVED_PAUSE
                } else {
                    MAX_PAUSE
                };
                let left = pause.min(longest).saturating_sub(began.elapsed());
                if left.is_zero() {
                    return;
                }
                tokio::time::sleep(left.min(LOOK_AGAIN)).await;
            }
        };
        tokio::select! {
            _ = cancelled(self.stop_signal.subscribe()) => Err(MediaError::Closed),
            _ = cancelled(dropped) => Err(MediaError::Closed),
            _ = waiting => Ok(()),
        }
    }

    /// Links to the same media, the likeliest first: the resolver's, or the original again when
    /// there is none.
    pub(super) async fn candidates(&self) -> Result<Vec<MediaSource>, MediaError> {
        let Some(resolver) = self.resolver() else {
            return Ok(vec![self.original.clone()]);
        };
        let mut found = resolver
            .candidates(self.original.clone())
            .await
            .map_err(|_| MediaError::ResolverFailed)?;
        found.truncate(MAX_CANDIDATES);
        Ok(found)
    }

    /// Asks for a fresh link without holding the transfer up: at most one a minute however
    /// many transfers are waiting. Transfers pick it up on their next try. A refresh that
    /// fails, or finds only other files, is simply tried again later.
    fn refresh_link(self: &Arc<Self>, generation: u64) {
        {
            let mut state = lock(&self.state);
            if state.refreshing
                || state.generation != generation
                || state
                    .resolves
                    .back()
                    .is_some_and(|last| last.elapsed() < REFRESH_EVERY)
            {
                return;
            }
            while state
                .resolves
                .front()
                .is_some_and(|time| time.elapsed() >= REFRESH_KEPT)
            {
                state.resolves.pop_front();
            }
            state.refreshing = true;
            state.resolves.push_back(Instant::now());
        }
        let session = self.clone();
        self.spawn(async move {
            let _ = session.refresh(generation).await;
            lock(&session.state).refreshing = false;
        });
    }

    async fn refresh(&self, generation: u64) -> Result<(), MediaError> {
        let _guard = tokio::select! { _ = cancelled(self.stop_signal.subscribe()) => return Err(MediaError::Closed), guard = self.resolve_lock.lock() => guard };
        if self.stopped() {
            return Err(MediaError::Closed);
        }
        if lock(&self.state).generation != generation {
            return Ok(());
        }
        self.renew().await
    }
}
