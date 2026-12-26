//! One machine's part in sharing the file: it gets chunks for its own player, and answers the
//! others' asks. The host reads the file; a guest gets chunks from the host and the helpers.
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
    pin::pin,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use bytes::{Bytes, BytesMut};
use futures::{
    StreamExt,
    future::{BoxFuture, pending},
    stream::FuturesUnordered,
};
use iroh::{
    EndpointId,
    endpoint::{Connection, RecvStream, SendStream, WriteError},
};
use tokio::{
    runtime::Handle,
    sync::{
        Notify, Semaphore,
        mpsc::{UnboundedSender, unbounded_channel},
        watch,
    },
    task::{AbortHandle, spawn_blocking},
    time::{Instant, sleep, sleep_until, timeout},
};

use super::{
    CHUNK, PIECE_BYTES,
    access::Access,
    chunk_len, chunks, directory,
    file::{FileError, SharedFile},
    links::{self, Links},
    piece_len, pieces,
    store::{Pieces, Store},
    wire::{Answer, Ask, DIGESTS, Digest, Generation, MediaUp},
};
use crate::media::{MediaError, lock};

/// How long the player waits for one chunk while nothing arrives from anyone before it hears
/// there is none. It asks again.
const CHUNK_LIMIT: Duration = Duration::from_secs(35);
/// The longest any one chunk may take, moving or not. Two friends loading four chunks each from
/// one home that uploads a megabit a second still get theirs.
pub(super) const CHUNK_MOST: Duration = Duration::from_secs(150);
/// How long someone may hand over nothing at all, or take nothing. Chunks from one person come
/// one after another, so one that has yet to start is fine while another moves, and one given up
/// on was sent for nothing. Someone who is gone is noticed sooner, by the link.
const STILL: Duration = Duration::from_secs(30);
/// How long a helper looks for a chunk someone asked it for. Less than [`STILL`], so they hear
/// from it before they give up on it.
const FILL_LIMIT: Duration = Duration::from_secs(25);
/// How long an unanswered digest request waits before it is sent again.
const DIGEST_AGAIN: Duration = Duration::from_secs(3);
/// With less than this loaded, a chunk that has not started to arrive is asked for elsewhere soon.
/// Not at once: a helper first gets it from the host, and asking that busy host for the same chunk
/// again delays everyone. At one second eight viewers cost the host 3.6 copies, at two 1.1.
const LOW: Duration = Duration::from_secs(10);
const HEDGE_LOW: Duration = Duration::from_secs(2);
const HEDGE_MOST: Duration = Duration::from_secs(15);
const HEDGE_AGAIN: Duration = Duration::from_millis(250);
/// Bytes a second assumed of someone not measured lately.
const GUESS: f64 = 2_000_000.0;
const STALE: Duration = Duration::from_secs(30);
/// Someone overtaken this many times running is left alone for a while.
const OVERTAKEN: u32 = 3;
const REST: Duration = Duration::from_secs(15);
/// Chunks sent at once, to everyone. The rest wait, the earliest in the film first, but someone
/// who is being sent nothing always gets one more.
const SENDS: usize = 8;
/// Of those, for one person, so somebody who stops reading holds up only themselves.
const SENDS_EACH: usize = 4;
/// How long the upload limit may send others' chunks ahead of someone's because theirs come
/// earlier in the film. Well under [`STILL`], or they would give up on what they wait for.
const PASSED_MOST: Duration = Duration::from_secs(10);
/// Asks answered at once for one person, however many connections they open.
const ANSWERS_EACH: usize = 8;
/// Bytes handed to a connection at a time, so a limit is kept to closely.
const WRITE: usize = 64 * 1024;
/// Chunks read from the file at once.
pub(super) const READS: usize = 4;
/// With this much already waiting to go out, a helper says so instead of queueing more.
const BACKLOG: Duration = Duration::from_secs(3);
const STOPPED: u32 = 1;
/// How often what a player opens a film with is looked for before one asks, and how long after
/// nobody had it.
const PRELOAD_TRIES: usize = 3;
const PRELOAD_AGAIN: Duration = Duration::from_secs(1);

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
    /// Received for a piece that someone else delivered first, or that never came whole.
    pub wasted: u64,
    /// Pieces that failed the host's digest.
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
    File {
        file: SharedFile,
        reads: Arc<Semaphore>,
    },
    /// Asks for digests on the party's connection. `me` is this guest's member id.
    Host {
        up: UnboundedSender<MediaUp>,
        me: AtomicU32,
    },
}

impl Origin {
    pub fn file(file: SharedFile) -> Self {
        Self::File {
            file,
            reads: Arc::new(Semaphore::new(READS)),
        }
    }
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
    /// When bytes last came from each person, and when each last took some.
    came: Moves,
    went: Moves,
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

type Outcome = Result<(), MediaError>;

/// The missing pieces of a chunk on their way, for everyone here who wants them. It stops when the
/// last one leaves.
struct Fill {
    done: watch::Receiver<Option<Outcome>>,
    /// Somebody's picture waits for it.
    urgent: watch::Sender<bool>,
    task: AbortHandle,
}

impl Fill {
    fn hurry(&self) {
        self.urgent
            .send_if_modified(|urgent| !std::mem::replace(urgent, true));
    }
}

impl Drop for Fill {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// One chunk being read, piece by piece as they come. Dropped, it wants no more of them.
pub(super) struct Reading {
    node: Arc<Node>,
    pieces: Arc<Pieces>,
    /// Brings what was missing, if anything was.
    fill: Option<Arc<Fill>>,
}

impl Reading {
    /// Piece `at`, checked against the host's digest, once it is here.
    pub async fn piece(&self, at: usize) -> Result<Bytes, MediaError> {
        loop {
            let grown = self.pieces.grown.notified();
            tokio::pin!(grown);
            grown.as_mut().enable();
            if self.node.closed.load(Ordering::Relaxed) {
                return Err(MediaError::Closed);
            }
            if let Some(bytes) = self.pieces.get(at) {
                return Ok(bytes);
            }
            let Some(fill) = &self.fill else {
                return Err(MediaError::Closed);
            };
            let mut done = fill.done.clone();
            let ended = tokio::select! {
                () = grown => continue,
                ended = done.wait_for(Option::is_some) => {
                    ended.ok().and_then(|outcome| outcome.clone())
                }
            };
            let error = ended.and_then(Result::err).unwrap_or(MediaError::Closed);
            return self.pieces.get(at).ok_or(error);
        }
    }

    /// Returns once the whole chunk is here.
    pub async fn whole(&self) -> Outcome {
        while let Some(at) = self.pieces.missing() {
            self.piece(at).await?;
        }
        Ok(())
    }

    fn hurry(&self) {
        if let Some(fill) = &self.fill {
            fill.hurry();
        }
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
    /// By chunk, one for each of its pieces.
    known: Mutex<HashMap<u64, Arc<[Digest]>>>,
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
            came: Moves::default(),
            went: Moves::default(),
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

    /// Chunk `index` for this machine's own player, whose picture may be waiting for it.
    pub fn read(self: &Arc<Self>, index: u64, urgent: bool) -> Reading {
        self.reading(index, Via::Anyone, urgent)
    }

    /// The player's picture has come to wait for chunk `index`, if it is on its way.
    pub fn hurry(&self, index: u64) {
        let fill = lock(&self.fills)
            .get(&(index, Via::Anyone))
            .and_then(Weak::upgrade);
        if let Some(fill) = fill {
            fill.hurry();
        }
    }

    fn reading(self: &Arc<Self>, index: u64, via: Via, urgent: bool) -> Reading {
        // The host's own player reads the file like everyone else's asks do.
        let via = match self.origin {
            Origin::File { .. } => Via::Origin,
            Origin::Host { .. } => via,
        };
        let len = chunk_len(self.size, index).unwrap_or(0);
        let pieces = self.store.chunk(index, len);
        let wanted = pieces.missing().is_some() && !self.closed.load(Ordering::Relaxed);
        Reading {
            node: self.clone(),
            fill: wanted.then(|| self.shared_fill(index, via, &pieces, urgent)),
            pieces,
        }
    }

    fn shared_fill(
        self: &Arc<Self>,
        index: u64,
        via: Via,
        pieces: &Arc<Pieces>,
        urgent: bool,
    ) -> Arc<Fill> {
        let mut fills = lock(&self.fills);
        // One that came to nothing is only kept by those who have yet to hear.
        if let Some(fill) = fills.get(&(index, via)).and_then(Weak::upgrade)
            && !matches!(*fill.done.borrow(), Some(Err(_)))
        {
            if urgent {
                fill.hurry();
            }
            return fill;
        }
        fills.retain(|_, fill| fill.strong_count() > 0);
        let (sender, done) = watch::channel(None);
        let (urgent, hurried) = watch::channel(urgent);
        let (node, pieces) = (self.clone(), pieces.clone());
        let task = tokio::spawn(async move {
            let want = Want {
                index,
                pieces: &pieces,
                urgent: hurried,
            };
            let outcome = match via {
                Via::Origin => node.ask_origin(&want).await,
                Via::Anyone => node.ask_anyone(&want).await,
            };
            sender.send_replace(Some(outcome));
        });
        let fill = Arc::new(Fill {
            done,
            urgent,
            task: task.abort_handle(),
        });
        fills.insert((index, via), Arc::downgrade(&fill));
        fill
    }

    /// Keeps a piece the host vouched for. Returns whether it was still missing.
    fn keep(&self, want: &Want, at: usize, bytes: Bytes) -> bool {
        !self.closed.load(Ordering::Relaxed) && self.store.put(want.index, want.pieces, at, bytes)
    }

    async fn ask_origin(self: &Arc<Self>, want: &Want<'_>) -> Outcome {
        match &self.origin {
            Origin::File { file, reads } => {
                // A read can't be stopped once it is handed over, so it waits here, where an ask
                // given up on leaves the line. One under way keeps its place until it is over.
                let place = reads.clone().acquire_owned().await;
                let place = place.map_err(|_| MediaError::Closed)?;
                let (file, index) = (file.clone(), want.index);
                let read = spawn_blocking(move || {
                    let _place = place;
                    let bytes = file.read(index)?;
                    let digests = Digest::of_pieces(&bytes);
                    Ok::<_, FileError>((bytes, digests))
                });
                let (mut bytes, digests) = match read.await {
                    Ok(Ok(read)) => read,
                    Ok(Err(FileError::Changed)) => {
                        return Err(MediaError::Representation("Shared file changed"));
                    }
                    Ok(Err(_)) | Err(_) => return Err(MediaError::Transport),
                };
                // Vouched for once, a chunk never changes, even if a save kept the file's time.
                let mut known = lock(&self.digests.known);
                if **known.entry(index).or_insert_with(|| digests.clone()) != *digests {
                    return Err(MediaError::Representation("Shared file changed"));
                }
                drop(known);
                for at in 0..digests.len() {
                    let piece = bytes.split_to(bytes.len().min(PIECE_BYTES));
                    self.keep(want, at, piece);
                }
                Ok(())
            }
            Origin::Host { .. } => {
                let host = self.access.host_id().ok_or(MediaError::Transport)?;
                let asked = self.ask(host, want, &self.arriving(want)).await;
                asked.map_err(|miss| match miss {
                    Miss::Corrupt => MediaError::Representation("Shared chunk rejected"),
                    _ => MediaError::Transport,
                })
            }
        }
    }

    /// The digests of `batch`, one chunk after another, if every one was vouched for before.
    pub fn known(&self, batch: Range<u64>) -> Option<Vec<Digest>> {
        let known = lock(&self.digests.known);
        let mut digests = Vec::new();
        for index in batch {
            digests.extend_from_slice(known.get(&index)?);
        }
        Some(digests)
    }

    /// The host's digests for chunk `index`, reading the file for them if need be. Host only.
    pub async fn digests(self: &Arc<Self>, index: u64) -> Option<Vec<Digest>> {
        if let Some(digests) = self.known(index..index + 1) {
            return Some(digests);
        }
        self.reading(index, Via::Origin, false).whole().await.ok()?;
        self.known(index..index + 1)
    }

    /// Digests the host sent. Only ones that were asked for count.
    pub fn digested(&self, first: u64, digests: Vec<Digest>) {
        if !lock(&self.digests.asked).contains_key(&first) {
            return;
        }
        let batch = first..(first + DIGESTS).min(chunks(self.size));
        let mut left = digests.as_slice();
        let mut known = lock(&self.digests.known);
        let mut whole = true;
        for index in batch {
            let count = pieces(chunk_len(self.size, index).unwrap_or(0));
            let Some((these, rest)) = left.split_at_checked(count) else {
                // The host couldn't read the rest. It is asked again no sooner than if it had
                // said nothing.
                whole = false;
                break;
            };
            known.entry(index).or_insert_with(|| these.into());
            left = rest;
        }
        drop(known);
        if whole {
            lock(&self.digests.asked).remove(&first);
        }
        self.digests.arrived.notify_waiters();
    }

    /// Waits for the host to vouch for chunk `index`, asking for its batch and the next.
    pub(super) async fn vouched(&self, index: u64) -> Option<Arc<[Digest]>> {
        loop {
            let arrived = self.digests.arrived.notified();
            tokio::pin!(arrived);
            arrived.as_mut().enable();
            if let Some(digests) = lock(&self.digests.known).get(&index) {
                return Some(digests.clone());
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

    /// Gets what a player opens the film with, its first chunk and its last, where the index of many
    /// films is. Starts once the host grants the film, and stops for as long as it takes that
    /// back; what came until then stays.
    pub async fn preload(self: &Arc<Self>) {
        let last = chunks(self.size).saturating_sub(1);
        let mut changed = self.access.watch();
        let mut tries = 0;
        while tries < PRELOAD_TRIES && !self.closed.load(Ordering::Relaxed) {
            let linked = self.linked.notified();
            tokio::pin!(linked);
            linked.as_mut().enable();
            if self.access.host_id().is_none() {
                if changed.changed().await.is_err() {
                    return;
                }
                continue;
            }
            let vouched = async { tokio::join!(self.vouched(0), self.vouched(last)) };
            if self.links.connected().is_empty() {
                // The digests come on the party's own connection, so they need not wait for a
                // way to the film.
                let vouched = async {
                    vouched.await;
                    pending::<()>().await;
                };
                tokio::select! {
                    () = linked => {}
                    told = changed.changed() => {
                        if told.is_err() {
                            return;
                        }
                    }
                    () = vouched => {}
                }
                continue;
            }
            let loaded = async {
                let (start, end) = (self.read(0, false), self.read(last, false));
                let (start, end, _) = tokio::join!(start.whole(), end.whole(), vouched);
                start.and(end).is_ok()
            };
            let taken_back = async {
                while self.access.host_id().is_some() && changed.changed().await.is_ok() {}
            };
            tokio::select! {
                loaded = loaded => {
                    if loaded {
                        return;
                    }
                    // Cut off midway, it waits for the next way to the film instead.
                    if !self.links.connected().is_empty() {
                        tries += 1;
                    }
                    sleep(PRELOAD_AGAIN).await;
                }
                () = taken_back => {}
            }
        }
    }

    /// Gets a chunk from whoever should have it, and from the next one when that one fails or
    /// takes too long, until time runs out.
    async fn ask_anyone(self: &Arc<Self>, want: &Want<'_>) -> Outcome {
        let began = Instant::now();
        let mut pause = Duration::from_millis(200);
        loop {
            let linked = self.linked.notified();
            tokio::pin!(linked);
            linked.as_mut().enable();
            if self.round(want, began).await.is_some() {
                return Ok(());
            }
            if Instant::now() + pause >= self.gives_up(began) {
                return Err(MediaError::Transport);
            }
            tokio::select! {
                () = sleep(pause) => {}
                () = &mut linked => {}
            }
            pause = (pause * 2).min(Duration::from_secs(2));
        }
    }

    /// When to stop looking for a chunk wanted since `began`, unless more arrives by then.
    fn gives_up(&self, began: Instant) -> Instant {
        let moved = self.came.last().map_or(began, |at| at.max(began));
        (moved + CHUNK_LIMIT).min(began + CHUNK_MOST)
    }

    /// Asks each person who may have the chunk at most once, each only for what is still missing.
    async fn round(self: &Arc<Self>, want: &Want<'_>, began: Instant) -> Option<()> {
        let mut left = self.order(want.index).into_iter();
        let mut running: FuturesUnordered<BoxFuture<'_, (EndpointId, Result<(), Miss>)>> =
            FuturesUnordered::new();
        let mut asked: Vec<EndpointId> = Vec::new();
        let start = |id: EndpointId, arrived: Arc<Arrived>| -> BoxFuture<'_, _> {
            Box::pin(async move { (id, self.ask_shared(id, want, &arrived).await) })
        };
        let first = left.next()?;
        asked.push(first);
        let mut arrived = Arc::new(self.arriving(want));
        running.push(start(first, arrived.clone()));
        // Everyone else gets the chunk from the host too, so a slow host is only waited for.
        let mut permit = None;
        let hedges = self.access.host_id() != Some(first);
        let mut hedge_at = Instant::now() + self.patience(first, arrived.len);
        let mut until = self.gives_up(began);
        loop {
            tokio::select! {
                Some((id, outcome)) = running.next() => {
                    asked.retain(|asked| *asked != id);
                    match outcome {
                        Ok(()) => {
                            for id in asked {
                                self.overtaken(id);
                            }
                            return Some(());
                        }
                        Err(miss) => self.missed(id, miss),
                    }
                    // Nothing is asked for twice any more, so another chunk may be.
                    if running.len() < 2 {
                        permit = None;
                    }
                    if !running.is_empty() {
                        continue;
                    }
                }
                () = sleep_until(hedge_at), if hedges && permit.is_none() && left.len() > 0 => {
                    // It is on its way, and here no later than from anyone asked now. Asking twice
                    // would slow down everybody's.
                    let next = left.as_slice()[0];
                    let anew = self.patience(next, self.arriving(want).len);
                    if let Some(rest) = arrived.rest().filter(|rest| *rest <= anew) {
                        hedge_at = Instant::now() + rest.clamp(HEDGE_AGAIN, HEDGE_LOW);
                        continue;
                    }
                    permit = self.hedge.try_acquire().ok();
                    if permit.is_none() {
                        hedge_at = Instant::now() + HEDGE_AGAIN;
                        continue;
                    }
                }
                () = sleep_until(until) => {
                    until = self.gives_up(began);
                    if until <= Instant::now() {
                        return None;
                    }
                    continue;
                }
            }
            let next = left.next()?;
            asked.push(next);
            arrived = Arc::new(self.arriving(want));
            hedge_at = Instant::now() + self.patience(next, arrived.len);
            running.push(start(next, arrived.clone()));
        }
    }

    /// The host's chunks are shared with anyone who asks this machine for the same one.
    async fn ask_shared(
        self: &Arc<Self>,
        id: EndpointId,
        want: &Want<'_>,
        arrived: &Arrived,
    ) -> Result<(), Miss> {
        if self.access.host_id() != Some(id) {
            return self.ask(id, want, arrived).await;
        }
        let mut urgent = want.urgent.clone();
        let hurried = *urgent.borrow_and_update();
        let reading = self.reading(want.index, Via::Origin, hurried);
        let whole = reading.whole();
        tokio::pin!(whole);
        let outcome = loop {
            tokio::select! {
                outcome = &mut whole => break outcome,
                Ok(()) = urgent.changed() => reading.hurry(),
            }
        };
        outcome.map_err(|error| match error {
            MediaError::Representation(_) => Miss::Corrupt,
            _ => Miss::Lost,
        })
    }

    /// Whom to ask for `index`, best first. Its owner is the helper it falls to, so the
    /// others can count on that helper having it. An owner asks the host.
    fn order(&self, index: u64) -> Vec<EndpointId> {
        let me = match &self.origin {
            Origin::Host { me, .. } if self.access.sends() => {
                Some((me.load(Ordering::Relaxed), self.links.endpoint().id()))
            }
            _ => None,
        };
        let helpers = self.access.helpers(me);
        let owner = directory::owner(self.generation, index, helpers.iter().map(|(_, id)| *id))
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

    /// How long to wait for `len` bytes from `id` before asking someone else as well.
    fn patience(&self, id: EndpointId, len: usize) -> Duration {
        let now = Instant::now();
        let people = lock(&self.people);
        let rate = |id: &EndpointId| person_rate(people.get(id), now);
        let host = self.access.host_id();
        let helper = (host != Some(id)).then(|| rate(&id));
        let host = host.map_or(GUESS, |host| rate(&host));
        let low = Duration::from_millis(self.loaded_ms.load(Ordering::Relaxed)) < LOW;
        patience(len, host, helper, low)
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

    /// An ask about to be made for what is still missing.
    fn arriving(&self, want: &Want) -> Arrived {
        let len = chunk_len(self.size, want.index).unwrap_or(0);
        let from = want.pieces.missing().unwrap_or_else(|| pieces(len));
        Arrived {
            from,
            len: len.saturating_sub(from * PIECE_BYTES),
            since: OnceLock::new(),
            bytes: AtomicUsize::new(0),
        }
    }

    /// Asks one person for the pieces from `arrived.from` on, and keeps each as soon as it matches
    /// the host's digest. What came before it broke off is kept too.
    async fn ask(&self, id: EndpointId, want: &Want<'_>, arrived: &Arrived) -> Result<(), Miss> {
        let len = chunk_len(self.size, want.index).ok_or(Miss::Unavailable)?;
        if arrived.len == 0 {
            return Ok(());
        }
        let conn = self.links.get(id).ok_or(Miss::Lost)?;
        let received = Received {
            node: self,
            bytes: AtomicU64::new(0),
            kept: AtomicU64::new(0),
        };
        let (came, mut unchecked) = unbounded_channel();
        let receiving = async {
            // Dropped with this, so whoever checks knows there is no more.
            let came = came;
            let mut recv = self.open(&conn, id, want, arrived.from).await?;
            let started = Instant::now();
            let _ = arrived.since.set(started);
            for at in arrived.from..pieces(len) {
                let size = piece_len(len, at);
                let mut piece = BytesMut::with_capacity(size);
                while piece.len() < size {
                    let part = recv
                        .read_chunk(size - piece.len())
                        .await
                        .map_err(|_| Miss::Lost)?
                        .ok_or(Miss::Unavailable)?;
                    self.came.note(id);
                    received
                        .bytes
                        .fetch_add(part.len() as u64, Ordering::Relaxed);
                    arrived.bytes.fetch_add(part.len(), Ordering::Relaxed);
                    piece.extend_from_slice(&part);
                }
                let _ = came.send((at, piece.freeze()));
            }
            self.measured(id, arrived.len, started.elapsed());
            Ok(())
        };
        // The digests are asked for now, so they are here when the first piece is. The chunk may
        // take the whole line.
        let checking = async {
            let digests = self.vouched(want.index).await.ok_or(Miss::NoDigest)?;
            while let Some((at, piece)) = unchecked.recv().await {
                self.check(id, want, &received, &digests, at, piece).await?;
            }
            Ok(())
        };
        let mut receiving = pin!(self.came.follow(id, receiving));
        let mut checking = pin!(checking);
        let came = tokio::select! {
            checked = &mut checking => return checked,
            came = &mut receiving => came.unwrap_or(Err(Miss::Lost)),
        };
        if came.is_err() && !lock(&self.digests.known).contains_key(&want.index) {
            return came;
        }
        timeout(STILL, checking)
            .await
            .unwrap_or(Err(Miss::NoDigest))?;
        came
    }

    /// Asks `id` for the chunk from piece `from` on, and returns once it starts to come. An ask
    /// nobody answered yet is made again when somebody's picture comes to wait for it.
    async fn open(
        &self,
        conn: &Connection,
        id: EndpointId,
        want: &Want<'_>,
        from: usize,
    ) -> Result<RecvStream, Miss> {
        let mut hurried = want.urgent.clone();
        loop {
            let urgent = *hurried.borrow_and_update();
            let ask = Ask {
                generation: self.generation,
                index: want.index,
                offset: u32::try_from(from * PIECE_BYTES).map_err(|_| Miss::Unavailable)?,
                urgent,
            };
            let (mut send, mut recv) = conn.open_bi().await.map_err(|_| Miss::Lost)?;
            send.write_all(&ask.encode())
                .await
                .map_err(|_| Miss::Lost)?;
            send.finish().map_err(|_| Miss::Lost)?;
            let mut answer = [0];
            tokio::select! {
                read = recv.read_exact(&mut answer) => read.map_err(|_| Miss::Lost)?,
                Ok(()) = hurried.changed(), if !urgent => continue,
            };
            self.came.note(id);
            return match Answer::decode(answer[0]) {
                Some(Answer::Chunk) => Ok(recv),
                Some(Answer::Denied) => Err(Miss::Denied),
                Some(Answer::Busy) => Err(Miss::Busy),
                Some(Answer::Unavailable) => Err(Miss::Unavailable),
                None => Err(Miss::Lost),
            };
        }
    }

    /// Keeps piece `at` from `id` if it is what the host vouched for.
    async fn check(
        &self,
        id: EndpointId,
        want: &Want<'_>,
        received: &Received<'_>,
        digests: &[Digest],
        at: usize,
        piece: Bytes,
    ) -> Result<(), Miss> {
        let unchecked = piece.clone();
        let digest = spawn_blocking(move || Digest::of(&unchecked)).await;
        if digest.as_ref().ok() != digests.get(at) {
            self.counters.rejected.fetch_add(1, Ordering::Relaxed);
            return Err(Miss::Corrupt);
        }
        let len = piece.len() as u64;
        if self.keep(want, at, piece) {
            received.kept.fetch_add(len, Ordering::Relaxed);
            let from = if self.access.host_id() == Some(id) {
                &self.counters.from_host
            } else {
                &self.counters.from_helpers
            };
            from.fetch_add(len, Ordering::Relaxed);
        }
        Ok(())
    }

    fn measured(&self, id: EndpointId, len: usize, took: Duration) {
        let mut people = lock(&self.people);
        let person = people.entry(id).or_default();
        person.failures = 0;
        person.overtaken = 0;
        // So little was on its way already when it started to come: it says nothing about speed.
        if len < 2 * PIECE_BYTES {
            return;
        }
        let rate = len as f64 / took.as_secs_f64().max(0.001);
        let now = Instant::now();
        let before = person.rate.filter(|(_, at)| now - *at < STALE);
        let rate = before.map_or(rate, |(before, _)| before * 0.7 + rate * 0.3);
        person.rate = Some((rate, now));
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
        // Everything arrived, or the one who asked wants no more of it.
        let over = send.stopped();
        let answered = async {
            let written = match self.find(Ask::decode(ask)).await {
                Ok((ask, reading)) => self.send(peer, &mut send, ask, &reading).await,
                Err(answer) => send.write_all(&[answer as u8]).await.is_ok(),
            };
            written && send.finish().is_ok()
        };
        let arrived = tokio::select! {
            () = self.access.forbidden(peer) => false,
            over = over => matches!(over, Ok(None)),
            () = linger(answered) => false,
        };
        if !arrived {
            let _ = send.reset(STOPPED.into());
        }
    }

    /// Finds what `ask` wants, from the first piece it lacks on.
    async fn find(self: &Arc<Self>, ask: Option<Ask>) -> Result<(Ask, Reading), Answer> {
        let ask = ask
            .filter(|ask| {
                let len = chunk_len(self.size, ask.index).unwrap_or(0);
                ask.generation == self.generation && (ask.offset as usize) < len
            })
            .ok_or(Answer::Unavailable)?;
        // The host has nobody to send people on to, so with it they queue.
        let helper = matches!(self.origin, Origin::Host { .. });
        if helper && self.outbox.backlog() > BACKLOG {
            return Err(Answer::Busy);
        }
        let reading = self.reading(ask.index, Via::Origin, ask.urgent);
        let first = reading.piece(ask.offset as usize / PIECE_BYTES);
        match timeout(FILL_LIMIT, first).await {
            Ok(Ok(_)) => Ok((ask, reading)),
            Ok(Err(_)) | Err(_) => Err(Answer::Unavailable),
        }
    }

    /// Sends the chunk from the byte asked for on, a helper each piece as soon as it has it.
    /// Returns whether all there was to have was written.
    async fn send(
        &self,
        peer: EndpointId,
        send: &mut SendStream,
        ask: Ask,
        reading: &Reading,
    ) -> bool {
        let (index, offset) = (ask.index, ask.offset as usize);
        let len = chunk_len(self.size, index).unwrap_or(0);
        let mut turn = self
            .outbox
            .turn(peer, index, ask.urgent, len.saturating_sub(offset))
            .await;
        let place = i32::try_from(send.id().index()).unwrap_or(i32::MAX);
        let _ = send.set_priority(priority(place, ask.urgent));
        let sending = async {
            send.write_all(&[Answer::Chunk as u8]).await?;
            for at in offset / PIECE_BYTES..pieces(len) {
                let asked = Instant::now();
                // They get the rest from someone else, and keep what they have.
                let Ok(mut piece) = reading.piece(at).await else {
                    break;
                };
                turn.waited(asked);
                while !piece.is_empty() {
                    let part = piece.split_to(piece.len().min(WRITE));
                    let size = part.len();
                    sleep_until(turn.due(turn.sent)).await;
                    turn.wrote(size);
                    send.write_chunk(part).await?;
                    self.went.note(peer);
                    self.counters.sent.fetch_add(size as u64, Ordering::Relaxed);
                }
            }
            Ok::<_, WriteError>(())
        };
        // Somebody who reads nothing frees the turn.
        matches!(self.went.follow(peer, sending).await, Some(Ok(())))
    }
}

/// How the stream opened `place`th on a connection ranks among the others there. The one asked for
/// first goes out whole before the next: side by side on a slow upload they would all come too
/// late. Those a picture waits for go before the rest.
fn priority(place: i32, urgent: bool) -> i32 {
    let half = i32::MAX / 2;
    let behind = place.min(half);
    if urgent { half - behind } else { -behind }
}

/// What a fill is after.
struct Want<'a> {
    index: u64,
    pieces: &'a Arc<Pieces>,
    urgent: watch::Receiver<bool>,
}

/// Waits for what was `written` to arrive: a whole chunk may still be waiting to go out. What was
/// cut off never will, so it ends at once and frees the place of whoever asked.
async fn linger(written: impl Future<Output = bool>) {
    if written.await {
        sleep(CHUNK_MOST).await;
    }
}

/// How long `len` bytes take from the host, and on through a helper if it goes that way,
/// at those bytes a second. Asking elsewhere sooner has the host send it twice, and on a slow
/// upload that delays everyone. With plenty loaded there is time for a little more.
fn patience(len: usize, host: f64, helper: Option<f64>, low: bool) -> Duration {
    let takes = |rate: f64| len as f64 / rate;
    let slack = if low { 0.0 } else { 0.5 };
    let takes = takes(host) + helper.map_or(0.0, takes) + slack;
    Duration::from_secs_f64(takes.min(HEDGE_MOST.as_secs_f64())).max(HEDGE_LOW)
}

fn person_rate(person: Option<&Person>, now: Instant) -> f64 {
    person
        .and_then(|person| person.rate)
        .filter(|(_, at)| now - *at < STALE)
        .map_or(GUESS, |(rate, _)| rate.max(1.0))
}

/// When something last moved between this machine and each person, on any stream.
#[derive(Default)]
struct Moves(Mutex<HashMap<EndpointId, Instant>>);

impl Moves {
    fn note(&self, id: EndpointId) {
        lock(&self.0).insert(id, Instant::now());
    }

    fn last(&self) -> Option<Instant> {
        lock(&self.0).values().max().copied()
    }

    /// `work`, unless nothing moves with `id` for [`STILL`], or it takes [`CHUNK_MOST`].
    async fn follow<T>(&self, id: EndpointId, work: impl Future<Output = T>) -> Option<T> {
        let began = Instant::now();
        let mut work = pin!(work);
        loop {
            let moved = lock(&self.0).get(&id).copied();
            let still = moved.map_or(began, |at| at.max(began)) + STILL;
            let until = still.min(began + CHUNK_MOST);
            if until <= Instant::now() {
                return None;
            }
            tokio::select! {
                done = &mut work => return Some(done),
                () = sleep_until(until) => {}
            }
        }
    }
}

/// How far along an ask is.
struct Arrived {
    /// The first piece asked for, and the bytes from there to the end of the chunk.
    from: usize,
    len: usize,
    since: OnceLock<Instant>,
    bytes: AtomicUsize,
}

impl Arrived {
    /// How long the rest takes at the pace so far. None before it starts.
    fn rest(&self) -> Option<Duration> {
        let took = self.since.get()?.elapsed().as_secs_f64();
        let bytes = self.bytes.load(Ordering::Relaxed);
        (bytes > 0).then(|| {
            Duration::from_secs_f64(took * self.len.saturating_sub(bytes) as f64 / bytes as f64)
        })
    }
}

/// Counts what arrived for nothing once an ask is over.
struct Received<'a> {
    node: &'a Node,
    bytes: AtomicU64,
    kept: AtomicU64,
}

impl Drop for Received<'_> {
    fn drop(&mut self) {
        let wasted = self.bytes.get_mut().saturating_sub(*self.kept.get_mut());
        self.node
            .counters
            .wasted
            .fetch_add(wasted, Ordering::Relaxed);
    }
}

/// Decides what goes out next. Friends watch the same moment, so the earliest chunk is the one
/// somebody runs out of first, and one a picture waits for already comes before any that is only
/// loaded ahead. Under a limit chunks go one after another: sent side by side they
/// would all arrive when the last one does. Someone further on still gets a turn now and then.
#[derive(Default)]
struct Outbox {
    state: Mutex<Queue>,
    moved: Notify,
}

/// What a picture waits for first, then by place in the film, then by who asked first.
type Place = (Reverse<bool>, u64, u64);

#[derive(Default)]
struct Queue {
    /// Bytes a second.
    limit: Option<u64>,
    waiting: BTreeMap<Place, EndpointId>,
    asked: u64,
    sending: HashMap<EndpointId, usize>,
    /// How much sending, at the limit, went to others while each person waiting waits.
    passed: HashMap<EndpointId, Duration>,
    /// When everything let through so far will have gone out.
    clear: Option<Instant>,
}

impl Queue {
    /// The first in line whose own share is not used up, while there is room for anyone. Someone
    /// being sent nothing needs no room, or two others could keep it all to themselves. Whoever
    /// one more chunk would keep waiting past [`PASSED_MOST`] comes before all that.
    fn next(&self) -> Option<Place> {
        let room = self.sending.values().sum::<usize>() < SENDS;
        let mut ready = (self.waiting.iter()).filter(|(_, peer)| match self.sending.get(*peer) {
            None => true,
            Some(sending) => room && *sending < SENDS_EACH,
        });
        let overdue = self.limit.and_then(|limit| {
            let one_more = spent(CHUNK as usize, limit);
            let passed = ready.clone().filter_map(|(place, peer)| {
                let passed = *self.passed.get(peer)?;
                (passed + one_more > PASSED_MOST).then_some((Reverse(passed), *place))
            });
            passed.min().map(|(_, place)| place)
        });
        overdue.or_else(|| ready.next().map(|(place, _)| *place))
    }

    /// `peer` has its turn, for as long as `takes`. Everyone else waits through it.
    fn serve(&mut self, peer: EndpointId, takes: Duration) {
        *self.sending.entry(peer).or_default() += 1;
        self.passed.remove(&peer);
        let others: HashSet<_> = (self.waiting.values().copied())
            .filter(|other| *other != peer)
            .collect();
        for other in others {
            *self.passed.entry(other).or_default() += takes;
        }
    }

    fn leave(&mut self, place: Place) {
        if let Some(peer) = self.waiting.remove(&place)
            && !self.waiting.values().any(|other| *other == peer)
        {
            self.passed.remove(&peer);
        }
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

    /// Waits until `len` bytes of chunk `index` may go out to `peer`.
    async fn turn(&self, peer: EndpointId, index: u64, urgent: bool, len: usize) -> Turn<'_> {
        let place = {
            let mut queue = lock(&self.state);
            queue.asked += 1;
            let place = (Reverse(urgent), index, queue.asked);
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
                    let limit = queue.limit;
                    let takes = limit.map(|limit| spent(len, limit));
                    let clears = takes.map(|takes| now + takes);
                    queue.serve(peer, takes.unwrap_or_default());
                    queue.clear = clears;
                    drop(queue);
                    drop(waiting);
                    return Turn {
                        outbox: self,
                        peer,
                        starts: now,
                        limit,
                        sent: 0,
                        clears,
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
    place: Place,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        lock(&self.outbox.state).leave(self.place);
        self.outbox.moved.notify_waiters();
    }
}

/// Permission to send one chunk.
struct Turn<'a> {
    outbox: &'a Outbox,
    peer: EndpointId,
    starts: Instant,
    limit: Option<u64>,
    sent: usize,
    /// When the queue counts on all of it having gone out.
    clears: Option<Instant>,
}

impl Turn<'_> {
    /// When the byte at `at` may go.
    fn due(&self, at: usize) -> Instant {
        self.limit
            .map_or(self.starts, |limit| self.starts + spent(at, limit))
    }

    /// `len` more bytes are on their way out.
    fn wrote(&mut self, len: usize) {
        self.sent += len;
    }

    /// There was nothing to send since `asked`. The time lost past when the next byte could have
    /// gone is not made up for, or what comes now would go out all at once.
    fn waited(&mut self, asked: Instant) {
        let ready = self.due(self.sent).max(asked);
        let lost = Instant::now().saturating_duration_since(ready);
        self.starts += lost;
        self.reschedule(self.clears.map(|clears| clears + lost));
    }

    /// The upload is free at `clears` instead, unless someone else has had a turn since.
    fn reschedule(&mut self, clears: Option<Instant>) {
        let mut queue = lock(&self.outbox.state);
        if clears.is_some() && queue.clear == self.clears {
            queue.clear = clears;
        }
        self.clears = clears;
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        // What was never sent leaves its time to the others.
        let unsent = self.due(self.sent).max(Instant::now());
        self.reschedule(self.clears.map(|_| unsent));
        count_down(&mut lock(&self.outbox.state).sending, self.peer);
        self.outbox.moved.notify_waiters();
    }
}

#[cfg(test)]
impl Node {
    /// The host's file, and the places for reading it.
    pub fn disk(&self) -> (&SharedFile, &Arc<Semaphore>) {
        let Origin::File { file, reads } = &self.origin else {
            panic!("a guest has no file");
        };
        (file, reads)
    }

    /// How many chunks are on their way.
    pub fn loading(&self) -> usize {
        let fills = lock(&self.fills);
        let under_way = fills.values().filter(|fill| fill.strong_count() > 0);
        under_way.count()
    }

    /// Holds these bytes as if they were the chunk.
    pub fn poison(&self, index: u64, mut bytes: Bytes) {
        let pieces = self.store.chunk(index, bytes.len());
        let mut at = 0;
        while !bytes.is_empty() {
            let piece = bytes.split_to(bytes.len().min(PIECE_BYTES));
            self.store.put(index, &pieces, at, piece);
            at += 1;
        }
    }

    /// The whole of chunk `index`.
    pub async fn chunk(self: &Arc<Self>, index: u64) -> Result<Bytes, MediaError> {
        let reading = self.read(index, false);
        let mut bytes = BytesMut::new();
        for at in 0..pieces(chunk_len(self.size, index).unwrap_or(0)) {
            bytes.extend_from_slice(&reading.piece(at).await?);
        }
        Ok(bytes.freeze())
    }

    /// How much of chunk `index` is here, in pieces from its start.
    pub fn held(&self, index: u64) -> usize {
        let len = chunk_len(self.size, index).unwrap_or(0);
        let missing = self.store.chunk(index, len).missing();
        missing.unwrap_or_else(|| pieces(len))
    }
}

#[cfg(test)]
mod outbox_tests {
    use super::*;
    use crate::party::MAX_MEMBERS;
    use futures::FutureExt;

    fn person() -> EndpointId {
        iroh::SecretKey::generate().public()
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_transfer_goes_on_while_it_moves_and_a_still_one_ends() {
        let moves = Moves::default();
        let (slow, still) = (person(), person());
        let trickle = async {
            for _ in 0..5 {
                sleep(STILL - Duration::from_secs(5)).await;
                moves.note(slow);
            }
        };
        assert!(moves.follow(slow, trickle).await.is_some());

        let began = Instant::now();
        let others = async {
            loop {
                sleep(Duration::from_secs(1)).await;
                moves.note(slow);
            }
        };
        tokio::select! {
            () = others => {}
            ended = moves.follow(still, pending::<()>()) => assert!(ended.is_none()),
        }
        assert_eq!(began.elapsed(), STILL);

        let began = Instant::now();
        let endless = async {
            loop {
                sleep(Duration::from_secs(1)).await;
                moves.note(slow);
            }
        };
        assert!(moves.follow::<()>(slow, endless).await.is_none());
        assert_eq!(began.elapsed(), CHUNK_MOST);
    }

    #[test]
    fn a_slow_host_is_not_asked_twice_for_what_it_is_still_sending_the_helper() {
        let len = CHUNK as usize;
        // Three megabits a second: the helper alone has the chunk after five seconds and a half.
        let slow = 3_000_000.0 / 8.0;
        for low in [true, false] {
            assert!(patience(len, slow, Some(GUESS), low) > Duration::from_secs(6));
        }
        assert_eq!(patience(len, 1.0, Some(1.0), false), HEDGE_MOST);
        assert_eq!(patience(len, 1e9, Some(1e9), true), HEDGE_LOW);
    }

    #[tokio::test(start_paused = true)]
    async fn two_who_load_ahead_leave_a_turn_for_a_third() {
        let outbox = Outbox::default();
        let mut held = Vec::new();
        for busy in [person(), person()] {
            for _ in 0..SENDS_EACH {
                held.push(outbox.turn(busy, 0, false, 1).now_or_never().unwrap());
            }
            assert!(outbox.turn(busy, 0, false, 1).now_or_never().is_none());
        }
        assert_eq!(held.len(), SENDS);
        let third = person();
        let one = outbox.turn(third, 9, false, 1).now_or_never();
        assert!(one.is_some());
        assert!(outbox.turn(third, 9, false, 1).now_or_never().is_none());
    }

    #[test]
    fn what_a_picture_waits_for_ranks_first_on_a_connection_then_the_one_asked_for_first() {
        let ranked = [(3, true), (900, true), (0, false), (1, false), (900, false)];
        let ranks = ranked.map(|(place, urgent)| priority(place, urgent));
        assert!(ranks.is_sorted_by(|a, b| a > b), "{ranks:?}");
        assert!(priority(i32::MAX, true) >= priority(0, false));
    }

    #[tokio::test(start_paused = true)]
    async fn under_a_limit_a_seek_goes_ahead_of_what_is_loaded_ahead() {
        let outbox = Outbox::default();
        outbox.set_limit(Some(CHUNK));
        let len = CHUNK as usize;
        outbox.turn(person(), 0, false, len).await.wrote(len);
        let order = Mutex::new(Vec::new());
        let send = |index, urgent| {
            let (outbox, order) = (&outbox, &order);
            async move {
                let mut turn = outbox.turn(person(), index, urgent, len).await;
                turn.wrote(len);
                lock(order).push(index);
            }
        };
        tokio::join!(
            send(1, false),
            send(2, false),
            send(90, true),
            send(80, true)
        );
        assert_eq!(*lock(&order), [80, 90, 1, 2]);
    }

    #[tokio::test(start_paused = true)]
    async fn under_a_limit_someone_further_on_is_never_kept_waiting_for_long() {
        nobody_waits_for_long_behind_someone_asking_without_end(false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn calling_everything_urgent_keeps_nobody_waiting_for_long() {
        nobody_waits_for_long_behind_someone_asking_without_end(true).await;
    }

    /// The lowest limit Settings offers, and a full party. One friend further back in the film asks
    /// without end; the others give up on whoever sends them nothing for [`STILL`].
    async fn nobody_waits_for_long_behind_someone_asking_without_end(urgent: bool) {
        let outbox = Outbox::default();
        outbox.set_limit(Some(10_000_000 / 8));
        let len = CHUNK as usize;
        let sent = |peer, index, urgent| {
            let outbox = &outbox;
            async move {
                let asked = Instant::now();
                let turn = outbox.turn(peer, index, urgent, len).await;
                let waited = asked.elapsed();
                sleep_until(turn.due(len)).await;
                waited
            }
        };
        let behind = async {
            let peer = person();
            let mut asks: FuturesUnordered<_> = (0..4).map(|at| sent(peer, at, urgent)).collect();
            for next in 4..500 {
                asks.next().await;
                asks.push(sent(peer, next, urgent));
            }
        };
        let ahead = (1..MAX_MEMBERS as u64 - 1).map(|other| async move {
            let peer = person();
            for step in 0..5 {
                let waited = sent(peer, other * 1_000 + step, false).await;
                assert!(waited < STILL, "chunk {step} of {other}: {waited:?}");
            }
        });
        tokio::select! {
            () = behind => panic!("the others never had all their turns"),
            _ = futures::future::join_all(ahead) => {}
        }
        assert!(
            lock(&outbox.state).passed.len() <= 1,
            "who left is forgotten"
        );
    }

    /// With upload to spare for all, the one who runs out first still goes first.
    #[tokio::test(start_paused = true)]
    async fn under_a_generous_limit_the_earliest_still_goes_first() {
        let outbox = Outbox::default();
        outbox.set_limit(Some(CHUNK));
        let len = CHUNK as usize;
        let (behind, ahead) = (person(), person());
        outbox.turn(behind, 0, false, len).await.wrote(len);
        let order = Mutex::new(Vec::new());
        let send = |peer, index| {
            let (outbox, order) = (&outbox, &order);
            async move {
                let mut turn = outbox.turn(peer, index, false, len).await;
                turn.wrote(len);
                lock(order).push(index);
            }
        };
        tokio::join!(
            send(ahead, 90),
            send(behind, 1),
            send(behind, 2),
            send(behind, 3)
        );
        assert_eq!(*lock(&order), [1, 2, 3, 90]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_cut_off_frees_its_place_at_once() {
        let began = Instant::now();
        let moves = Moves::default();
        let stuck = moves.follow(person(), pending::<Result<(), WriteError>>());
        linger(async { matches!(stuck.await, Some(Ok(()))) }).await;
        assert_eq!(began.elapsed(), STILL);
        linger(async { true }).await;
        assert_eq!(began.elapsed(), STILL + CHUNK_MOST);
    }

    #[tokio::test(start_paused = true)]
    async fn someone_who_stops_reading_leaves_turns_for_the_others() {
        let outbox = Outbox::default();
        let (stuck, waiting) = (person(), person());
        let mut held = Vec::new();
        while let Some(turn) = outbox.turn(stuck, 0, false, 1).now_or_never() {
            held.push(turn);
        }
        assert_eq!(held.len(), SENDS_EACH);
        assert!(outbox.turn(waiting, 9, false, 1).now_or_never().is_some());
        held.pop();
        assert!(outbox.turn(stuck, 0, false, 1).now_or_never().is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn under_a_limit_the_earliest_chunk_goes_next() {
        let outbox = Outbox::default();
        outbox.set_limit(Some(1_000));
        let started = Instant::now();
        outbox.turn(person(), 5, false, 1_000).await.wrote(1_000);
        let order = Mutex::new(Vec::new());
        let send = |index| {
            let (outbox, order) = (&outbox, &order);
            async move {
                let mut turn = outbox.turn(person(), index, false, 1_000).await;
                turn.wrote(1_000);
                lock(order).push((index, started.elapsed().as_secs()));
            }
        };
        tokio::join!(send(8), send(6), send(7));
        assert_eq!(*lock(&order), [(6, 1), (7, 2), (8, 3)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_turn_given_up_leaves_the_time_it_did_not_use_to_the_next() {
        let outbox = Outbox::default();
        outbox.set_limit(Some(1_000));
        let began = Instant::now();
        let secs = Duration::from_secs;

        let unused = outbox.turn(person(), 0, false, 60_000).await;
        let next = async {
            let turn = outbox.turn(person(), 1, false, 60_000).await;
            (turn, began.elapsed())
        };
        let gives_up = async {
            sleep(secs(2)).await;
            drop(unused);
        };
        let ((mut partly, waited), ()) = tokio::join!(next, gives_up);
        assert_eq!(waited, secs(2), "nothing was sent");

        partly.wrote(5_000);
        sleep(secs(1)).await;
        drop(partly);
        assert_eq!(outbox.backlog(), secs(4), "what was sent still counts");

        // Whoever ends late has no say over the turn after theirs.
        let late = outbox.turn(person(), 2, false, 1_000).await;
        let _after = outbox.turn(person(), 3, false, 10_000).await;
        drop(late);
        assert_eq!(outbox.backlog(), secs(10));
    }

    #[tokio::test(start_paused = true)]
    async fn after_a_piece_that_came_late_the_rest_still_keeps_to_the_limit() {
        let outbox = Outbox::default();
        outbox.set_limit(Some(1_000));
        let began = Instant::now();
        let at = |seconds| began + Duration::from_secs(seconds);
        let mut turn = outbox.turn(person(), 0, false, 4_000).await;
        turn.waited(Instant::now());
        turn.wrote(1_000);
        // The next could have gone after one second and came after five.
        sleep_until(at(5)).await;
        turn.waited(began);
        assert_eq!(turn.due(turn.sent), at(5));
        turn.wrote(1_000);
        assert_eq!(turn.due(turn.sent), at(6));
        assert_eq!(outbox.backlog(), Duration::from_secs(3));

        // One that is early changes nothing, nor does a friend who reads slowly.
        turn.waited(Instant::now());
        assert_eq!(turn.due(turn.sent), at(6));
        sleep_until(at(9)).await;
        turn.waited(Instant::now());
        assert_eq!(turn.due(turn.sent), at(6));
    }

    #[tokio::test]
    async fn a_few_bytes_say_nothing_about_how_fast_someone_is() {
        let network = links::MediaNetwork::Loopback;
        let (up, _ups) = unbounded_channel();
        let node = Node::start(
            Generation::new().unwrap(),
            CHUNK,
            Origin::Host {
                up,
                me: AtomicU32::new(1),
            },
            Access::guest(false),
            Links::new(links::bind(network).await.unwrap(), network),
        );
        let friend = person();
        let seen = || lock(&node.people)[&friend];
        let rate = || seen().rate.map(|(rate, _)| rate);
        let instant = Duration::from_millis(1);

        node.missed(friend, Miss::Lost);
        node.overtaken(friend);
        node.measured(friend, 2 * PIECE_BYTES - 1, instant);
        assert_eq!((seen().failures, seen().overtaken), (0, 0));
        assert_eq!(rate(), None);

        node.measured(friend, 2 * PIECE_BYTES, Duration::from_secs(1));
        assert_eq!(rate(), Some(2.0 * PIECE_BYTES as f64));
        node.measured(friend, 1, instant);
        assert_eq!(rate(), Some(2.0 * PIECE_BYTES as f64));
        node.close().await;
    }
}
