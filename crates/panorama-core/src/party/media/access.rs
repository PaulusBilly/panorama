//! Who this machine may exchange the file with, right now.
use std::{collections::VecDeque, sync::Mutex, time::Duration};

use iroh::EndpointId;
use tokio::{sync::watch, time::Instant};

use super::wire::Card;
use crate::{media::lock, party::host::HOST_ID};

/// How long a guest may pass chunks on after it last asked the host.
pub(super) const LEASE: Duration = Duration::from_secs(5);
/// How often it asks.
pub(super) const RENEW: Duration = Duration::from_secs(2);

pub(super) struct Access {
    state: Mutex<State>,
    /// Moves whenever the people or the permission to send may have changed.
    changed: watch::Sender<()>,
}

struct State {
    peers: Vec<Card>,
    /// Off until this person agrees to pass chunks on. The host agreed by picking the file.
    sends: bool,
    authority: Authority,
}

enum Authority {
    /// The host's own list is the truth.
    Host,
    /// Good for [`LEASE`] from when this machine asked, however late the answer came, so a guest
    /// cut off from the host stops sending by itself.
    Lease {
        until: Option<Instant>,
        asked: VecDeque<(u64, Instant)>,
        next: u64,
    },
}

impl Access {
    pub fn host() -> Self {
        Self::new(true, Authority::Host)
    }

    pub fn guest(sends: bool) -> Self {
        Self::new(
            sends,
            Authority::Lease {
                until: None,
                asked: VecDeque::new(),
                next: 0,
            },
        )
    }

    fn new(sends: bool, authority: Authority) -> Self {
        Self {
            state: Mutex::new(State {
                peers: Vec::new(),
                sends,
                authority,
            }),
            changed: watch::Sender::new(()),
        }
    }

    pub fn watch(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    pub fn set_peers(&self, peers: Vec<Card>) {
        let mut state = lock(&self.state);
        if state.peers != peers {
            state.peers = peers;
            drop(state);
            self.changed.send_replace(());
        }
    }

    pub fn set_sends(&self, sends: bool) {
        lock(&self.state).sends = sends;
        self.changed.send_replace(());
    }

    pub fn sends(&self) -> bool {
        lock(&self.state).sends
    }

    pub fn peers(&self) -> Vec<Card> {
        lock(&self.state).peers.clone()
    }

    pub fn knows(&self, id: EndpointId) -> bool {
        lock(&self.state)
            .peers
            .iter()
            .any(|peer| peer.route.id == id)
    }

    /// The host's media address, on a guest.
    pub fn host_id(&self) -> Option<EndpointId> {
        lock(&self.state)
            .peers
            .iter()
            .find(|peer| peer.member_id == HOST_ID)
            .map(|peer| peer.route.id)
    }

    /// The guests who pass chunks on, `me` among them while it does, in an order everyone
    /// shares.
    pub fn helpers(&self, me: Option<(u32, EndpointId)>) -> Vec<(u32, EndpointId)> {
        let state = lock(&self.state);
        let mut helpers = state
            .peers
            .iter()
            .filter(|peer| peer.helps && peer.member_id != HOST_ID)
            .map(|peer| (peer.member_id, peer.route.id))
            .chain(me)
            .collect::<Vec<_>>();
        helpers.sort_unstable_by_key(|(member_id, _)| *member_id);
        helpers
    }

    /// Whether to send `to` more of the file at `now`. Asked again before every piece.
    pub fn may_send(&self, to: EndpointId, now: Instant) -> bool {
        let state = lock(&self.state);
        state.sends
            && match &state.authority {
                Authority::Host => true,
                Authority::Lease { until, .. } => until.is_some_and(|until| now < until),
            }
            && state.peers.iter().any(|peer| peer.route.id == to)
    }

    /// Returns as soon as `to` may be sent nothing more.
    pub async fn forbidden(&self, to: EndpointId) {
        let mut changed = self.watch();
        while self.may_send(to, Instant::now()) {
            let ends = match &lock(&self.state).authority {
                Authority::Host => None,
                Authority::Lease { until, .. } => *until,
            };
            tokio::select! {
                changed = changed.changed() => if changed.is_err() { return },
                () = tokio::time::sleep_until(ends.unwrap_or_else(Instant::now)), if ends.is_some() => {}
            }
        }
    }

    /// Starts asking the host whether this guest may go on, at `now`. The answer must carry the
    /// number returned.
    pub fn renew(&self, now: Instant) -> Option<u64> {
        let mut state = lock(&self.state);
        let Authority::Lease { asked, next, .. } = &mut state.authority else {
            return None;
        };
        let nonce = *next;
        *next += 1;
        asked.push_back((nonce, now));
        while asked
            .front()
            .is_some_and(|(_, at)| now.saturating_duration_since(*at) >= LEASE)
        {
            asked.pop_front();
        }
        Some(nonce)
    }

    /// The host said yes to `nonce`. An answer nobody asked for, or used before, counts for
    /// nothing.
    pub fn renewed(&self, nonce: u64) {
        let mut state = lock(&self.state);
        if let Authority::Lease { until, asked, .. } = &mut state.authority
            && let Some(at) = asked.iter().position(|(asked, _)| *asked == nonce)
        {
            let (_, asked_at) = asked[at];
            // Older questions answered after this one would only shorten the lease.
            asked.drain(..=at);
            *until = Some(asked_at + LEASE);
        }
    }

    /// Forgets everyone and every permission, until the host grants them again.
    pub fn revoke(&self) {
        let mut state = lock(&self.state);
        state.peers.clear();
        if let Authority::Lease { until, asked, .. } = &mut state.authority {
            *until = None;
            asked.clear();
        }
        drop(state);
        self.changed.send_replace(());
    }
}
