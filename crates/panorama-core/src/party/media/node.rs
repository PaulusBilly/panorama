//! One machine's part in sharing the file: it gets chunks for its own player, and answers the
//! others' asks. The host reads the file; a guest gets chunks from the host and the helpers.
use std::{
    collections::{BTreeMap, HashMap, hash_map::Entry},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use bytes::{Bytes, BytesMut};
use futures::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use iroh::{
    EndpointId,
    endpoint::{RecvStream, SendStream, WriteError},
};
use tokio::{
    runtime::Handle,
    sync::{Notify, Semaphore, mpsc::UnboundedSender, watch},
    task::{AbortHandle, spawn_blocking},
    time::{Instant, sleep, sleep_until, timeout},
};

use super::{
    CHUNK,
    access::Access,
    chunk_len, chunks,
    file::{FileError, SharedFile},
    links::{self, Links},
    store::Store,
    wire::{Answer, Ask, DIGESTS, Digest, Generation, MediaUp},
};
use crate::media::{MediaError, lock};

/// How long the player waits for one chunk before it hears there is none. It asks again.
pub(super) const CHUNK_LIMIT: Duration = Duration::from_secs(35);
/// How long one person gets to hand over one chunk. Four on their way share a home's upload, and
/// one given up on was sent for nothing. Someone who is gone is noticed sooner, by the link.
const ASK_LIMIT: Duration = Duration::from_secs(30);
/// How long a helper looks for a chunk someone asked it for.
const FILL_LIMIT: Duration = Duration::from_secs(10);
/// How long an unanswered digest request waits before it is sent again.
const DIGEST_AGAIN: Duration = Duration::from_secs(3);
/// With less than this loaded, a chunk that has not started to arrive is asked for elsewhere soon.
/// Not at once: a helper first gets it from the host, and asking that busy host for the same chunk
/// again delays everyone. At one second eight viewers cost the host 3.6 copies, at two 1.1.
const LOW: Duration = Duration::from_secs(10);
const HEDGE_LOW: Duration = Duration::from_secs(2);
const HEDGE_MOST: Duration = Duration::from_secs(6);
const HEDGE_AGAIN: Duration = Duration::from_millis(250);
/// Bytes a second assumed of someone not measured lately.
const GUESS: f64 = 2_000_000.0;
const STALE: Duration = Duration::from_secs(30);
/// Someone overtaken this many times running is left alone for a while.
const OVERTAKEN: u32 = 3;
const REST: Duration = Duration::from_secs(15);
/// Chunks sent at once, to everyone. The rest wait, the earliest in the film first.
const SENDS: usize = 8;
/// Of those, for one person, so somebody who stops reading holds up only themselves.
const SENDS_EACH: usize = 4;
/// Asks answered at once for one person, however many connections they open.
const ANSWERS_EACH: usize = 8;
const PIECE: usize = 64 * 1024;
/// With this much already waiting to go out, a helper says so instead of queueing more.
const BACKLOG: Duration = Duration::from_secs(3);
const STOPPED: u32 = 1;

/// How a guest passes chunks on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Uploads {
    pub helps: bool,
    /// The most to send, in bytes a second.
    pub limit: Option<u64>,
}

/// Bytes of the film moved so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transfers {
    pub from_host: u64,
    pub from_helpers: u64,
    pub sent: u64,
    /// Received for a chunk that someone else delivered first.
    pub wasted: u64,
    /// Chunks that failed the host's digest.
    pub rejected: u64,
}

#[derive(Default)]
struct Counters {
    from_host: AtomicU64,
    from_helpers: AtomicU64,
    sent: AtomicU64,
    wasted: AtomicU64,
    rejected: AtomicU64,
}

pub(super) enum Origin {
    File(SharedFile),
    /// Asks for digests on the party's connection. `me` is this guest's member id.
    Host {
        up: UnboundedSender<MediaUp>,
        me: AtomicU32,
    },
}

pub(super) struct Node {
    pub generation: Generation,
    pub size: u64,
    pub access: Access,
    pub links: Links,
    origin: Origin,
    store: Store,
    digests: Digests,
    fills: Mutex<HashMap<(u64, Via), Weak<Fill>>>,
    people: Mutex<HashMap<EndpointId, Person>>,
    /// A second ask for a chunk that is taking long: one at a time.
    hedge: Semaphore,
    outbox: Outbox,
    /// Asks being answered, by who asked.
    answering: Mutex<HashMap<EndpointId, usize>>,
    counters: Counters,
    /// How much the player has loaded, in milliseconds.
    loaded_ms: AtomicU64,
    /// Someone new can be asked.
    linked: Notify,
    tasks: Mutex<Vec<AbortHandle>>,
    pub runtime: Handle,
    closed: AtomicBool,
}

/// Where a chunk may come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Via {
    Anyone,
    /// The host or its file: the only way to get a chunk for someone else, so two helpers never
    /// wait on each other.
    Origin,
}

type Outcome = Result<Bytes, MediaError>;

/// A chunk on its way, shared by everyone here who wants it. It stops when the last one leaves.
struct Fill {
    done: watch::Receiver<Option<Outcome>>,
    task: AbortHandle,
}

impl Drop for Fill {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Why someone didn't deliver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Miss {
    /// No connection, or it broke or went quiet.
    Lost,
    Denied,
    Busy,
    Unavailable,
    /// The bytes aren't the host's.
    Corrupt,
    /// The host didn't vouch for the chunk in time.
    NoDigest,
}

/// What this machine has seen of someone it asks.
#[derive(Clone, Copy, Debug, Default)]
struct Person {
    /// Bytes a second, smoothed, and when last measured.
    rate: Option<(f64, Instant)>,
    failures: u32,
    overtaken: u32,
    rests_until: Option<Instant>,
    corrupt: bool,
}

#[derive(Default)]
struct Digests {
    known: Mutex<HashMap<u64, Digest>>,
    asked: Mutex<HashMap<u64, Instant>>,
    arrived: Notify,
}

impl Node {
    pub fn start(
        generation: Generation,
        size: u64,
        origin: Origin,
        access: Access,
        links: Links,
    ) -> Arc<Self> {
        let node = Arc::new(Self {
            generation,
            size,
            access,
            links,
            origin,
            store: Store::default(),
            digests: Digests::default(),
            fills: Mutex::default(),
            people: Mutex::default(),
            hedge: Semaphore::new(1),
            outbox: Outbox::default(),
            answering: Mutex::default(),
            counters: Counters::default(),
            loaded_ms: AtomicU64::new(0),
            linked: Notify::new(),
            tasks: Mutex::default(),
            runtime: Handle::current(),
            closed: AtomicBool::new(false),
        });
        let links = tokio::spawn(links::run(Arc::downgrade(&node)));
        node.own(links.abort_handle());
        node
    }

    /// Ends `task` with the node.
    pub fn own(&self, task: AbortHandle) {
        lock(&self.tasks).push(task);
    }

    pub fn set_limit(&self, bytes_a_second: Option<u64>) {
        self.outbox.set_limit(bytes_a_second);
    }

    pub fn set_loaded(&self, loaded: Duration) {
        let ms = u64::try_from(loaded.as_millis()).unwrap_or(u64::MAX);
        self.loaded_ms.store(ms, Ordering::Relaxed);
    }

    /// This guest rejoined the party and has a new member id.
    pub fn set_me(&self, member_id: u32) {
        if let Origin::Host { me, .. } = &self.origin {
            me.store(member_id, Ordering::Relaxed);
        }
    }

    pub fn linked(&self) {
        self.linked.notify_waiters();
    }

    pub fn transfers(&self) -> Transfers {
        let of = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        Transfers {
            from_host: of(&self.counters.from_host),
            from_helpers: of(&self.counters.from_helpers),
            sent: of(&self.counters.sent),
            wasted: of(&self.counters.wasted),
            rejected: of(&self.counters.rejected),
        }
    }

    /// Ends every transfer and forgets every byte.
    pub async fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.access.revoke();
        for task in lock(&self.tasks).drain(..) {
            task.abort();
        }
        self.store.clear();
        self.links.close().await;
    }

    /// Chunk `index` for this machine's own player.
    pub async fn chunk(self: &Arc<Self>, index: u64) -> Outcome {
        self.fill(index, Via::Anyone).await
    }

    async fn fill(self: &Arc<Self>, index: u64, via: Via) -> Outcome {
        if self.closed.load(Ordering::Relaxed) {
            return Err(MediaError::Closed);
        }
        if let Some(bytes) = self.store.get(index) {
            return Ok(bytes);
        }
        // The host's own player reads the file like everyone else's asks do.
        let via = match self.origin {
            Origin::File(_) => Via::Origin,
            Origin::Host { .. } => via,
        };
        let fill = self.shared_fill(index, via);
        let mut done = fill.done.clone();
        let outcome = done.wait_for(Option::is_some).await;
        outcome
            .ok()
            .and_then(|outcome| outcome.clone())
            .unwrap_or(Err(MediaError::Closed))
    }

    fn shared_fill(self: &Arc<Self>, index: u64, via: Via) -> Arc<Fill> {
        let mut fills = lock(&self.fills);
        if let Some(fill) = fills.get(&(index, via)).and_then(Weak::upgrade) {
            return fill;
        }
        fills.retain(|_, fill| fill.strong_count() > 0);
        let (sender, done) = watch::channel(None);
        let node = self.clone();
        let task = tokio::spawn(async move {
            let outcome = match via {
                Via::Origin => node.ask_origin(index).await,
                Via::Anyone => node.ask_anyone(index).await,
            };
            if let Ok(bytes) = &outcome {
                node.store.put(index, bytes.clone());
            }
            sender.send_replace(Some(outcome));
        });
        let fill = Arc::new(Fill {
            done,
            task: task.abort_handle(),
        });
        fills.insert((index, via), Arc::downgrade(&fill));
        fill
    }

    async fn ask_origin(&self, index: u64) -> Outcome {
        match &self.origin {
            Origin::File(file) => {
                let file = file.clone();
                let read = spawn_blocking(move || {
                    let bytes = file.read(index)?;
                    let digest = Digest::of(&bytes);
                    Ok::<_, FileError>((bytes, digest))
                });
                let (bytes, digest) = match read.await {
                    Ok(Ok(read)) => read,
                    Ok(Err(FileError::Changed)) => {
                        return Err(MediaError::Representation("Shared file changed"));
                    }
                    Ok(Err(_)) | Err(_) => return Err(MediaError::Transport),
                };
                // Vouched for once, a chunk never changes, even if a save kept the file's time.
                if *lock(&self.digests.known).entry(index).or_insert(digest) != digest {
                    return Err(MediaError::Representation("Shared file changed"));
                }
                Ok(bytes)
            }
            Origin::Host { .. } => {
                let host = self.access.host_id().ok_or(MediaError::Transport)?;
                let asked = self.ask(host, index, &Arrived::default()).await;
                asked.map_err(|miss| match miss {
                    Miss::Corrupt => MediaError::Representation("Shared chunk rejected"),
                    _ => MediaError::Transport,
                })
            }
        }
    }

    /// The host's digest for `index`, reading the file for it if need be. Host only.
    pub async fn digest(self: &Arc<Self>, index: u64) -> Option<Digest> {
        let known = |node: &Self| lock(&node.digests.known).get(&index).copied();
        if let Some(digest) = known(self) {
            return Some(digest);
        }
        self.fill(index, Via::Origin).await.ok()?;
        known(self)
    }

    /// Digests the host sent. Only ones that were asked for count.
    pub fn digested(&self, first: u64, digests: Vec<Digest>) {
        let all = chunks(self.size).saturating_sub(first).min(DIGESTS);
        match lock(&self.digests.asked).entry(first) {
            Entry::Vacant(_) => return,
            Entry::Occupied(asked) if digests.len() as u64 >= all => {
                asked.remove();
            }
            // The host couldn't read the rest. It is asked again no sooner than if it had
            // said nothing.
            Entry::Occupied(_) => {}
        }
        let mut known = lock(&self.digests.known);
        for (index, digest) in (first..chunks(self.size)).zip(digests) {
            known.entry(index).or_insert(digest);
        }
        drop(known);
        self.digests.arrived.notify_waiters();
    }

    /// Waits for the host to vouch for `index`, asking for its batch and the next.
    pub(super) async fn vouched(&self, index: u64) -> Option<Digest> {
        loop {
            let arrived = self.digests.arrived.notified();
            tokio::pin!(arrived);
            arrived.as_mut().enable();
            if let Some(digest) = lock(&self.digests.known).get(&index) {
                return Some(*digest);
            }
            let Origin::Host { up, .. } = &self.origin else {
                return None;
            };
            let batch = index / DIGESTS * DIGESTS;
            for first in [batch, batch + DIGESTS] {
                let last = (first + DIGESTS).min(chunks(self.size)).saturating_sub(1);
                if first > last || lock(&self.digests.known).contains_key(&last) {
                    continue;
                }
                let now = Instant::now();
                let mut asked = lock(&self.digests.asked);
                if asked.get(&first).is_none_or(|at| now - *at >= DIGEST_AGAIN) {
                    asked.insert(first, now);
                    let generation = self.generation;
                    up.send(MediaUp::Digests { generation, first }).ok()?;
                }
            }
            let _ = timeout(DIGEST_AGAIN, arrived).await;
        }
    }

    /// Gets a chunk from whoever should have it, and from the next one when that one fails or
    /// takes too long, until time runs out.
    async fn ask_anyone(self: &Arc<Self>, index: u64) -> Outcome {
        let deadline = Instant::now() + CHUNK_LIMIT;
        let mut pause = Duration::from_millis(200);
        loop {
            let linked = self.linked.notified();
            tokio::pin!(linked);
            linked.as_mut().enable();
            if let Some(bytes) = self.round(index, deadline).await {
                return Ok(bytes);
            }
            if Instant::now() + pause >= deadline {
                return Err(MediaError::Transport);
            }
            tokio::select! {
                () = sleep(pause) => {}
                () = &mut linked => {}
            }
            pause = (pause * 2).min(Duration::from_secs(2));
        }
    }

    /// Asks each person who may have `index` at most once.
    async fn round(self: &Arc<Self>, index: u64, deadline: Instant) -> Option<Bytes> {
        let mut left = self.order(index).into_iter();
        let mut running: FuturesUnordered<BoxFuture<'_, (EndpointId, Result<Bytes, Miss>)>> =
            FuturesUnordered::new();
        let mut asked: Vec<EndpointId> = Vec::new();
        let start = |id: EndpointId, arrived: Arc<Arrived>| -> BoxFuture<'_, _> {
            Box::pin(async move { (id, self.ask_shared(id, index, &arrived).await) })
        };
        let first = left.next()?;
        asked.push(first);
        let mut arrived = Arc::new(Arrived::default());
        running.push(start(first, arrived.clone()));
        // Everyone else gets the chunk from the host too, so a slow host is only waited for.
        let mut permit = None;
        let hedges = self.access.host_id() != Some(first);
        let mut hedge_at = Instant::now() + self.patience(first, index);
        loop {
            tokio::select! {
                Some((id, outcome)) = running.next() => {
                    asked.retain(|asked| *asked != id);
                    match outcome {
                        Ok(bytes) => {
                            for id in asked {
                                self.overtaken(id);
                            }
                            return Some(bytes);
                        }
                        Err(miss) => self.missed(id, miss),
                    }
                    if !running.is_empty() {
                        continue;
                    }
                }
                () = sleep_until(hedge_at), if hedges && permit.is_none() && left.len() > 0 => {
                    // It is on its way. Asking twice would slow down everybody's.
                    let len = chunk_len(self.size, index).unwrap_or(0);
                    if let Some(rest) = arrived.rest(len).filter(|rest| *rest < HEDGE_LOW) {
                        hedge_at = Instant::now() + rest.max(HEDGE_AGAIN);
                        continue;
                    }
                    permit = self.hedge.try_acquire().ok();
                    if permit.is_none() {
                        hedge_at = Instant::now() + HEDGE_AGAIN;
                        continue;
                    }
                }
                () = sleep_until(deadline) => return None,
            }
            let next = left.next()?;
            asked.push(next);
            arrived = Arc::new(Arrived::default());
            running.push(start(next, arrived.clone()));
            hedge_at = Instant::now() + self.patience(next, index);
        }
    }

    /// The host's chunks are shared with anyone who asks this machine for the same one.
    async fn ask_shared(
        self: &Arc<Self>,
        id: EndpointId,
        index: u64,
        arrived: &Arrived,
    ) -> Result<Bytes, Miss> {
        if self.access.host_id() != Some(id) {
            return self.ask(id, index, arrived).await;
        }
        self.fill(index, Via::Origin)
            .await
            .map_err(|error| match error {
                MediaError::Representation(_) => Miss::Corrupt,
                _ => Miss::Lost,
            })
    }

    /// Whom to ask for `index`, best first. Its owner is the helper its index falls to, so the
    /// others can count on that helper having it. An owner asks the host.
    fn order(&self, index: u64) -> Vec<EndpointId> {
        let me = match &self.origin {
            Origin::Host { me, .. } if self.access.sends() => {
                Some((me.load(Ordering::Relaxed), self.links.endpoint().id()))
            }
            _ => None,
        };
        let helpers = self.access.helpers(me);
        let owner = (!helpers.is_empty())
            .then(|| helpers[(index % helpers.len() as u64) as usize].1)
            .filter(|owner| me.is_none_or(|(_, me)| me != *owner));
        let now = Instant::now();
        let people = lock(&self.people);
        let connected = self.links.connected();
        let ready = |id: &EndpointId| {
            connected.contains(id)
                && people.get(id).is_none_or(|person| {
                    !person.corrupt && person.rests_until.is_none_or(|until| until <= now)
                })
        };
        let host = self.access.host_id();
        let mut others = helpers
            .iter()
            .map(|(_, id)| *id)
            .filter(|id| Some(*id) != owner && me.is_none_or(|(_, me)| me != *id))
            .collect::<Vec<_>>();
        others.sort_by(|a, b| {
            let rate = |id| person_rate(people.get(id), now);
            rate(b).total_cmp(&rate(a))
        });
        let mut order = owner.into_iter().chain(host).chain(others);
        // A host that is resting is still the only one who surely has the chunk.
        let (mut ready, resting): (Vec<_>, Vec<_>) = order.by_ref().partition(|id| ready(id));
        ready.extend(resting.into_iter().filter(|id| {
            Some(*id) == host
                && connected.contains(id)
                && people.get(id).is_none_or(|person| !person.corrupt)
        }));
        ready
    }

    /// How long to wait for `id` before asking someone else as well.
    fn patience(&self, id: EndpointId, index: u64) -> Duration {
        if Duration::from_millis(self.loaded_ms.load(Ordering::Relaxed)) < LOW {
            return HEDGE_LOW;
        }
        let rate = person_rate(lock(&self.people).get(&id), Instant::now());
        let len = chunk_len(self.size, index).unwrap_or(0) as f64;
        // The owner may have yet to fetch it, so twice over.
        Duration::from_secs_f64(2.0 * len / rate + 0.5).clamp(HEDGE_LOW, HEDGE_MOST)
    }

    fn overtaken(&self, id: EndpointId) {
        let mut people = lock(&self.people);
        let person = people.entry(id).or_default();
        person.overtaken += 1;
        if person.overtaken >= OVERTAKEN {
            person.overtaken = 0;
            person.rests_until = Some(Instant::now() + REST);
        }
    }

    fn missed(&self, id: EndpointId, miss: Miss) {
        let mut people = lock(&self.people);
        let person = people.entry(id).or_default();
        let rest = match miss {
            Miss::Corrupt => {
                person.corrupt = true;
                return;
            }
            Miss::Unavailable | Miss::NoDigest => return,
            Miss::Busy => Duration::from_secs(1),
            Miss::Lost | Miss::Denied => {
                person.failures += 1;
                // A little apart, so friends who lost the same person don't return together.
                let spread = 1.0 + f64::from(id.as_bytes()[0]) / 512.0;
                Duration::from_secs(1 << person.failures.min(5)).mul_f64(spread / 2.0)
            }
        };
        person.rests_until = Some(Instant::now() + rest);
    }

    /// Asks one person for one chunk, and checks it against the host's digest.
    async fn ask(&self, id: EndpointId, index: u64, arrived: &Arrived) -> Result<Bytes, Miss> {
        let len = chunk_len(self.size, index).ok_or(Miss::Unavailable)?;
        let conn = self.links.get(id).ok_or(Miss::Lost)?;
        let mut received = Received {
            node: self,
            bytes: 0,
            kept: false,
        };
        let ask = async {
            let (mut send, mut recv) = conn.open_bi().await.map_err(|_| Miss::Lost)?;
            let ask = Ask {
                generation: self.generation,
                index,
            };
            send.write_all(&ask.encode())
                .await
                .map_err(|_| Miss::Lost)?;
            send.finish().map_err(|_| Miss::Lost)?;
            let mut answer = [0];
            recv.read_exact(&mut answer).await.map_err(|_| Miss::Lost)?;
            match Answer::decode(answer[0]) {
                Some(Answer::Chunk) => {}
                Some(Answer::Denied) => return Err(Miss::Denied),
                Some(Answer::Busy) => return Err(Miss::Busy),
                Some(Answer::Unavailable) => return Err(Miss::Unavailable),
                None => return Err(Miss::Lost),
            }
            let started = Instant::now();
            let _ = arrived.since.set(started);
            let mut bytes = BytesMut::with_capacity(len);
            while bytes.len() < len {
                let piece = recv
                    .read_chunk(len - bytes.len())
                    .await
                    .map_err(|_| Miss::Lost)?
                    .ok_or(Miss::Lost)?;
                received.bytes += piece.len() as u64;
                bytes.extend_from_slice(&piece);
                arrived.bytes.store(bytes.len(), Ordering::Relaxed);
            }
            self.measured(id, len, started.elapsed());
            Ok(bytes.freeze())
        };
        let bytes = timeout(ASK_LIMIT, ask).await.unwrap_or(Err(Miss::Lost))?;
        let expected = timeout(ASK_LIMIT, self.vouched(index))
            .await
            .ok()
            .flatten()
            .ok_or(Miss::NoDigest)?;
        let checked = bytes.clone();
        let digest = spawn_blocking(move || Digest::of(&checked)).await;
        if digest.ok() != Some(expected) {
            self.counters.rejected.fetch_add(1, Ordering::Relaxed);
            return Err(Miss::Corrupt);
        }
        received.kept = true;
        let from = if self.access.host_id() == Some(id) {
            &self.counters.from_host
        } else {
            &self.counters.from_helpers
        };
        from.fetch_add(len as u64, Ordering::Relaxed);
        Ok(bytes)
    }

    fn measured(&self, id: EndpointId, len: usize, took: Duration) {
        let rate = len as f64 / took.as_secs_f64().max(0.001);
        let now = Instant::now();
        let mut people = lock(&self.people);
        let person = people.entry(id).or_default();
        let before = person.rate.filter(|(_, at)| now - *at < STALE);
        let rate = before.map_or(rate, |(before, _)| before * 0.7 + rate * 0.3);
        person.rate = Some((rate, now));
        person.failures = 0;
        person.overtaken = 0;
    }

    /// Answers one ask from `peer`. Stops at once when the host, or this person, takes back the
    /// permission: what was written but has not arrived yet is dropped too.
    pub async fn answer(
        self: Arc<Self>,
        peer: EndpointId,
        mut send: SendStream,
        mut recv: RecvStream,
    ) {
        let Some(_answering) = Answering::start(&self, peer) else {
            let _ = send.write_all(&[Answer::Busy as u8]).await;
            let _ = send.finish();
            return;
        };
        let mut ask = [0; Ask::LEN];
        if !matches!(
            timeout(Duration::from_secs(5), recv.read_exact(&mut ask)).await,
            Ok(Ok(()))
        ) {
            return;
        }
        if !self.access.may_send(peer, Instant::now()) {
            let _ = send.write_all(&[Answer::Denied as u8]).await;
            let _ = send.finish();
            return;
        }
        let answered = async {
            let ask = Ask::decode(ask);
            match self.find(ask).await {
                Ok(bytes) => self.send(peer, &mut send, ask.index, bytes).await,
                Err(answer) => {
                    let _ = send.write_all(&[answer as u8]).await;
                }
            }
            // Written is not sent: a whole chunk may still be waiting to go out.
            let _ = send.finish();
            timeout(ASK_LIMIT, send.stopped()).await.is_ok()
        };
        let arrived = tokio::select! {
            () = self.access.forbidden(peer) => false,
            arrived = answered => arrived,
        };
        if !arrived {
            let _ = send.reset(STOPPED.into());
        }
    }

    async fn find(self: &Arc<Self>, ask: Ask) -> Result<Bytes, Answer> {
        if ask.generation != self.generation || chunk_len(self.size, ask.index).is_none() {
            return Err(Answer::Unavailable);
        }
        // The host has nobody to send people on to, so with it they queue.
        let helper = matches!(self.origin, Origin::Host { .. });
        if helper && self.outbox.backlog() > BACKLOG {
            return Err(Answer::Busy);
        }
        timeout(FILL_LIMIT, self.fill(ask.index, Via::Origin))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(Answer::Unavailable)
    }

    async fn send(&self, peer: EndpointId, send: &mut SendStream, index: u64, bytes: Bytes) {
        let turn = self.outbox.turn(peer, index, bytes.len()).await;
        // The one asked for first goes out whole before the next. Side by side on a slow upload
        // they would all come too late.
        let place = i32::try_from(send.id().index()).unwrap_or(i32::MAX);
        let _ = send.set_priority(-place);
        let sending = async {
            send.write_all(&[Answer::Chunk as u8]).await?;
            for (piece, at) in bytes.chunks(PIECE).zip((0..).step_by(PIECE)) {
                sleep_until(turn.due(at)).await;
                send.write_all(piece).await?;
                self.counters
                    .sent
                    .fetch_add(piece.len() as u64, Ordering::Relaxed);
            }
            Ok::<_, WriteError>(())
        };
        // By then they have given up on it, so somebody who reads nothing frees the turn.
        if timeout(ASK_LIMIT, sending).await.is_err() {
            let _ = send.reset(STOPPED.into());
        }
    }
}

fn person_rate(person: Option<&Person>, now: Instant) -> f64 {
    person
        .and_then(|person| person.rate)
        .filter(|(_, at)| now - *at < STALE)
        .map_or(GUESS, |(rate, _)| rate.max(1.0))
}

/// How far along an ask is.
#[derive(Default)]
struct Arrived {
    since: OnceLock<Instant>,
    bytes: AtomicUsize,
}

impl Arrived {
    /// How long the rest of a chunk of `len` takes at the pace so far. None before it starts.
    fn rest(&self, len: usize) -> Option<Duration> {
        let took = self.since.get()?.elapsed().as_secs_f64();
        let bytes = self.bytes.load(Ordering::Relaxed);
        (bytes > 0).then(|| {
            Duration::from_secs_f64(took * len.saturating_sub(bytes) as f64 / bytes as f64)
        })
    }
}

/// Counts what arrived for nothing when an ask is dropped, fails or is rejected.
struct Received<'a> {
    node: &'a Node,
    bytes: u64,
    kept: bool,
}

impl Drop for Received<'_> {
    fn drop(&mut self) {
        if !self.kept {
            self.node
                .counters
                .wasted
                .fetch_add(self.bytes, Ordering::Relaxed);
        }
    }
}

/// Decides what goes out next. Friends watch the same moment, so the earliest chunk is the one
/// somebody runs out of first. Under a limit chunks go one after another: sent side by side they
/// would all arrive when the last one does.
#[derive(Default)]
struct Outbox {
    state: Mutex<Queue>,
    moved: Notify,
}

#[derive(Default)]
struct Queue {
    /// Bytes a second.
    limit: Option<u64>,
    /// By place in the film, then by who asked first.
    waiting: BTreeMap<(u64, u64), EndpointId>,
    asked: u64,
    sending: HashMap<EndpointId, usize>,
    /// When everything let through so far will have gone out.
    clear: Option<Instant>,
}

impl Queue {
    /// The first in line whose own share is not used up, while there is room for anyone.
    fn next(&self) -> Option<(u64, u64)> {
        let room = self.sending.values().sum::<usize>() < SENDS;
        self.waiting
            .iter()
            .find(|(_, peer)| self.sending.get(*peer).is_none_or(|n| *n < SENDS_EACH))
            .map(|(place, _)| *place)
            .filter(|_| room)
    }
}

impl Outbox {
    fn set_limit(&self, bytes_a_second: Option<u64>) {
        let mut queue = lock(&self.state);
        queue.limit = bytes_a_second.map(|limit| limit.max(1));
        queue.clear = None;
        drop(queue);
        self.moved.notify_waiters();
    }

    /// How long a chunk asked for now would wait, as far as the limit tells.
    fn backlog(&self) -> Duration {
        let queue = lock(&self.state);
        let Some(limit) = queue.limit else {
            return Duration::ZERO;
        };
        let sending = queue.clear.map_or(Duration::ZERO, |clear| {
            clear.saturating_duration_since(Instant::now())
        });
        sending + spent(queue.waiting.len() * CHUNK as usize, limit)
    }

    /// Waits until chunk `index` may go out to `peer`.
    async fn turn(&self, peer: EndpointId, index: u64, len: usize) -> Turn<'_> {
        let place = {
            let mut queue = lock(&self.state);
            queue.asked += 1;
            let place = (index, queue.asked);
            queue.waiting.insert(place, peer);
            place
        };
        let waiting = Waiting {
            outbox: self,
            place,
        };
        loop {
            let moved = self.moved.notified();
            tokio::pin!(moved);
            moved.as_mut().enable();
            let clear = {
                let mut queue = lock(&self.state);
                let now = Instant::now();
                let clear = queue.clear.filter(|clear| *clear > now);
                let next = queue.next() == Some(place);
                if next && clear.is_none() {
                    *queue.sending.entry(peer).or_default() += 1;
                    queue.clear = queue.limit.map(|limit| now + spent(len, limit));
                    let limit = queue.limit;
                    drop(queue);
                    drop(waiting);
                    return Turn {
                        outbox: self,
                        peer,
                        starts: now,
                        limit,
                    };
                }
                clear.filter(|_| next)
            };
            match clear {
                Some(clear) => tokio::select! {
                    () = sleep_until(clear) => {}
                    () = moved => {}
                },
                None => moved.await,
            }
        }
    }
}

fn count_down(counts: &mut HashMap<EndpointId, usize>, id: EndpointId) {
    if let Some(count) = counts.get_mut(&id) {
        *count -= 1;
        if *count == 0 {
            counts.remove(&id);
        }
    }
}

/// One ask being answered.
struct Answering<'a> {
    node: &'a Node,
    peer: EndpointId,
}

impl<'a> Answering<'a> {
    /// None while as many as one person may have are under way.
    fn start(node: &'a Node, peer: EndpointId) -> Option<Self> {
        let mut answering = lock(&node.answering);
        let count = answering.entry(peer).or_default();
        if *count >= ANSWERS_EACH {
            return None;
        }
        *count += 1;
        Some(Self { node, peer })
    }
}

impl Drop for Answering<'_> {
    fn drop(&mut self) {
        count_down(&mut lock(&self.node.answering), self.peer);
    }
}

fn spent(bytes: usize, limit: u64) -> Duration {
    Duration::from_secs_f64(bytes as f64 / limit as f64)
}

/// A place in the queue, given up when the one who asked goes away.
struct Waiting<'a> {
    outbox: &'a Outbox,
    place: (u64, u64),
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        lock(&self.outbox.state).waiting.remove(&self.place);
        self.outbox.moved.notify_waiters();
    }
}

/// Permission to send one chunk.
struct Turn<'a> {
    outbox: &'a Outbox,
    peer: EndpointId,
    starts: Instant,
    limit: Option<u64>,
}

impl Turn<'_> {
    /// When the byte at `at` may go.
    fn due(&self, at: usize) -> Instant {
        self.limit
            .map_or(self.starts, |limit| self.starts + spent(at, limit))
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        count_down(&mut lock(&self.outbox.state).sending, self.peer);
        self.outbox.moved.notify_waiters();
    }
}

#[cfg(test)]
impl Node {
    pub fn poison(&self, index: u64, bytes: Bytes) {
        self.store.put(index, bytes);
    }
}

#[cfg(test)]
mod outbox_tests {
    use super::*;
    use futures::FutureExt;

    fn person() -> EndpointId {
        iroh::SecretKey::generate().public()
    }

    #[tokio::test(start_paused = true)]
    async fn someone_who_stops_reading_leaves_turns_for_the_others() {
        let outbox = Outbox::default();
        let (stuck, waiting) = (person(), person());
        let mut held = Vec::new();
        while let Some(turn) = outbox.turn(stuck, 0, 1).now_or_never() {
            held.push(turn);
        }
        assert_eq!(held.len(), SENDS_EACH);
        assert!(outbox.turn(waiting, 9, 1).now_or_never().is_some());
        held.pop();
        assert!(outbox.turn(stuck, 0, 1).now_or_never().is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn under_a_limit_the_earliest_chunk_goes_next() {
        let outbox = Outbox::default();
        outbox.set_limit(Some(1_000));
        let started = Instant::now();
        drop(outbox.turn(person(), 5, 1_000).await);
        let order = Mutex::new(Vec::new());
        let send = |index| {
            let (outbox, order) = (&outbox, &order);
            async move {
                let _turn = outbox.turn(person(), index, 1_000).await;
                lock(order).push((index, started.elapsed().as_secs()));
            }
        };
        tokio::join!(send(8), send(6), send(7));
        assert_eq!(*lock(&order), [(6, 1), (7, 2), (8, 3)]);
    }
}
