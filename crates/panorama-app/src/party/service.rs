//! The party's network side, on the services runtime. One task owns the endpoint and the
//! session; each connection has a reader task and a writer task. The GPUI side talks to it
//! through [`Input`] and hears back through [`Event`]. Dropping the inputs leaves the party.
use super::{
    EndReason, HeardHealth, InviteLink, Link, PartySync, PartyView, Role, RosterRow, ShortCode,
    share::{Receiving, ShareError},
    trace,
};
use crate::playback::{
    host::Command,
    report::{self, Reports},
};
use futures::channel::mpsc as gpui_mpsc;
use panorama_core::{
    party::{
        Action, ByeReason, ConnId, Down, Hidden, HostInput, HostLink, HostOutput, HostSession,
        HostSettings, MAX_MEMBERS, MemberInput, MemberOutput, MemberSession, MemberState,
        MemberView, Notice, NoticeKind, PartyMedia, PlaybackState, Problem, SharedLink, SoundBatch,
        SourceHealth, TimelineOffset, TrackChoice, Up, decode_down, decode_up, encode,
        invites::{InviteService, Issued, ServiceError},
        media::{
            HostMedia, MediaDown, MediaNetwork, MediaSetupError, MediaUp, Permissions, SharedFile,
            SharedInfo, Uploads,
        },
        transport::{
            Join, PartyConn, PartyEndpoint, PartyPath, PartyReceiver, PartySecret, PartySender,
            PathKind, TransportError, invite_link, parse_ticket,
        },
    },
    store::{Key, Store},
};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    runtime::Handle,
    sync::{
        OwnedSemaphorePermit, Semaphore,
        mpsc::{self, UnboundedReceiver, UnboundedSender, unbounded_channel},
    },
    task::{JoinHandle, JoinSet},
};

const TICK: Duration = Duration::from_millis(250);
/// How long a goodbye waits for the other side to close before the connection goes.
const GRACE: Duration = Duration::from_secs(2);
/// The host moves its own player only when it is this far off the party's timeline.
const HOST_SLACK: f64 = 0.5;
const KEY: &str = "party.key";
/// Lines a peer may leave unread before it is dropped.
const QUEUE: usize = 256;
/// Lines a second a member may send, after a burst of [`BURST`]: a ping every 2 s and a report
/// a second leave room for the fastest key repeat on seek.
pub(super) const RATE: f64 = 30.0;
pub(super) const BURST: f64 = 60.0;
/// Connections the host holds at once, joined, knocking or still shaking hands.
const MAX_PEERS: usize = MAX_MEMBERS * 2;
/// How long someone turned away at the door waits before knocking again.
const KNOCK_COOLDOWN: Duration = Duration::from_secs(120);
/// The least a room code is kept before another is asked for, however late this computer's clock
/// says it is. The service lets one go after 12 hours.
const CODE_SHOWN: Duration = Duration::from_secs(60 * 60);
/// How long ending the party waits for the invite service to forget the room code.
const REVOKE_WAIT: Duration = Duration::from_secs(3);

/// From the GPUI side.
// Each lives for one message and goes at once; boxing the media buys nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
pub(super) enum Input {
    /// The user's own play, pause or seek.
    Local(Action),
    /// The local player, on change and while playing.
    Report {
        state: MemberState,
        position: f64,
        duration: Option<f64>,
    },
    /// How the local player's source keeps up, each time it is measured.
    Health(SourceHealth),
    /// Host: the local player opened this media at `at` seconds, from `link`.
    Media {
        media: PartyMedia,
        at: f64,
        link: Option<HostLink>,
    },
    /// Member: the lent link `film`'s player opened ran out. `answer` gets another, or `None`
    /// when there is none to have.
    Renew {
        film: (String, String),
        answer: UnboundedSender<Option<SharedLink>>,
    },
    /// Member: this install's addon links, to answer the host's offer with.
    Addons(Hidden<Vec<url::Url>>),
    /// Member: whether the window is behind another one.
    Background(bool),
    /// Member: whether the playing source is the host's release, and whether it is surely of the
    /// same film or episode.
    Release {
        matched: bool,
        same_title: bool,
    },
    /// Member: how far this copy runs from the host's.
    Offset(TimelineOffset),
    /// Member: whether to match this copy by sound. Asking again starts over.
    Listen {
        on: bool,
        epoch: u64,
    },
    /// What the local player just heard itself play.
    Heard(SoundBatch),
    /// Member: this person is choosing or opening another copy on their own.
    Detour,
    /// Member: why this person can't play, or `None` once they can.
    Problem(Option<Problem>),
    /// Member: the player opened a new file.
    Reopened,
    /// Member: back in the party with the host's film still open, here.
    Resumed {
        state: MemberState,
        position: f64,
        duration: Option<f64>,
    },
    Settings(HostSettings),
    /// Host: the local player's audio and subtitle tracks.
    Tracks(TrackChoice),
    Sync(PartySync),
    /// Host: leave the lobby, so the party plays once everyone is ready.
    Start,
    StartAnyway,
    /// Host: stop waiting for the friends holding the party now.
    PlayOn,
    /// Member: whether the party goes on without this person for the rest of the film.
    NoWait(bool),
    /// Host: the film closed; everyone waits in the lobby for the next one.
    Stop,
    /// Host: let in someone who knocked with the room code.
    Admit(ConnId),
    /// Host: turn a knock away.
    TurnAway(ConnId),
    /// Host: retire the room code and get a new one. Those already in stay.
    NewCode,
    /// Host: get this file ready to stream to friends, sending at most `limit` bytes a second.
    /// The answer carries `ask`.
    Share {
        ask: u64,
        path: Hidden<PathBuf>,
        limit: Option<u64>,
    },
    /// Host: the most to send from now on, in bytes a second.
    ShareLimit(Option<u64>),
    /// Host: stop streaming this file, if it is still the one shared.
    Unshare(SharedInfo),
    /// Host: whether this person may stream the shared file.
    AllowStream {
        member_id: u32,
        allowed: bool,
    },
    /// Member: this person agreed to stream the host's file, for the `take`th time.
    Take {
        info: SharedInfo,
        take: u64,
        uploads: Uploads,
    },
    /// Member: back in the party with a file already being streamed.
    Resume(Arc<Receiving>),
}

/// To the GPUI side.
pub(super) enum Event {
    View(PartyView),
    /// Host: how everyone's source keeps up.
    Health(BTreeMap<u32, HeardHealth>),
    /// Apply to the playback host as is: these never count as the user's actions.
    Player(Command),
    /// Member: open this media.
    Load(PartyMedia),
    /// Member: this install holds the host's addon, so the host's own link should follow.
    Claimed,
    /// Member: the host's link to what plays.
    Link(SharedLink),
    /// Member: the host lends nothing any more.
    NotLent,
    /// Member: the host's track choice.
    Tracks(TrackChoice),
    /// Member: the host closed the film.
    Stop,
    /// Member let in by room code: the full invite, to rejoin with.
    Pass(InviteLink),
    /// Host: the file asked for is ready to play and announce, or why it isn't.
    Shared(u64, Result<SharedInfo, ShareError>),
    /// Member: the shared file, agreed to for the so-manieth time, is ready to open, or this
    /// machine couldn't connect for it.
    Taken(SharedInfo, u64, Result<Arc<Receiving>, MediaSetupError>),
    /// Member: whether the shared file can be reached, or streamed at all, changed.
    Streaming,
}

pub(super) struct Spawned {
    pub task: JoinHandle<()>,
    pub inputs: UnboundedSender<Input>,
    pub events: gpui_mpsc::UnboundedReceiver<Event>,
}

pub(super) fn host(
    runtime: &Handle,
    store: Option<Arc<Store>>,
    name: String,
    settings: HostSettings,
    sync: PartySync,
    reports: Reports,
) -> Spawned {
    spawn(runtime, reports, move |inputs, events| async move {
        Host::run(store, name, settings, sync, inputs, events).await
    })
}

pub(super) fn member(
    runtime: &Handle,
    store: Option<Arc<Store>>,
    name: String,
    join: Join,
    sync: PartySync,
    reports: Reports,
) -> Spawned {
    spawn(runtime, reports, move |inputs, events| async move {
        run_member(store, name, join, sync, inputs, events).await
    })
}

fn spawn<F, Fut>(runtime: &Handle, reports: Reports, run: F) -> Spawned
where
    F: FnOnce(UnboundedReceiver<Input>, Events) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let (inputs, receiver) = unbounded_channel();
    let (sender, events) = gpui_mpsc::unbounded();
    // Not a `Job`: leaving must not cut the goodbye short, and the task ends by itself once
    // the inputs close.
    let task = runtime.spawn(run(receiver, Events::new(sender, reports)));
    Spawned {
        inputs,
        events,
        task,
    }
}

/// Sends the view only when it changed.
struct Events {
    sender: gpui_mpsc::UnboundedSender<Event>,
    shown: Option<PartyView>,
    /// The figures last sent.
    heard: BTreeMap<u32, HeardHealth>,
    reports: Reports,
}

impl Events {
    fn new(sender: gpui_mpsc::UnboundedSender<Event>, reports: Reports) -> Self {
        Self {
            sender,
            reports,
            shown: None,
            heard: BTreeMap::new(),
        }
    }

    fn send(&self, event: Event) {
        let _ = self.sender.unbounded_send(event);
    }

    fn player(&self, command: Command) {
        trace(|| format!("apply {}", describe(&command)));
        self.send(Event::Player(command));
    }

    fn view(&mut self, view: &PartyView) {
        if self.shown.as_ref() != Some(view) {
            self.shown = Some(view.clone());
            self.send(Event::View(view.clone()));
        }
    }

    fn health(&mut self, heard: BTreeMap<u32, HeardHealth>) {
        if self.heard != heard {
            self.heard = heard.clone();
            self.send(Event::Health(heard));
        }
    }
}

fn describe(command: &Command) -> String {
    match command {
        Command::SetPaused(paused) => format!("paused={paused}"),
        Command::Seek(to) => format!("seek={to:.3}"),
        Command::SetSpeed(speed) => format!("speed={speed:.3}"),
        _ => "other".into(),
    }
}

async fn bind(store: Option<&Store>) -> Result<PartyEndpoint, TransportError> {
    let key = Key::pref(KEY).ok();
    let stored = key
        .as_ref()
        .and_then(|key| store?.get(key).ok().flatten())
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok());
    let (endpoint, bytes) = PartyEndpoint::bind(stored).await?;
    if stored != Some(bytes)
        && let (Some(store), Some(key)) = (store, key)
    {
        let _ = store.set(&key, &bytes);
    }
    Ok(endpoint)
}

/// One connection's writer: lines in order, then a graceful close.
pub(super) enum Out {
    Line(String),
    Close,
}

/// The lines waiting for one connection's writer, at most [`QUEUE`] of them, so a peer that
/// stops reading costs a bounded amount of memory before it is dropped.
pub(super) struct Queue(mpsc::Sender<Out>);

/// The peer left [`QUEUE`] lines unread, or its writer is gone.
#[derive(Debug)]
pub(super) struct Stalled;

impl Queue {
    pub(super) fn new() -> (Self, mpsc::Receiver<Out>) {
        let (sender, receiver) = mpsc::channel(QUEUE);
        (Self(sender), receiver)
    }

    pub(super) fn line(&self, line: String) -> Result<(), Stalled> {
        self.0.try_send(Out::Line(line)).map_err(|_| Stalled)
    }

    /// Asks the writer to say goodbye after what is queued; `false` when it can't take that.
    fn close(&self) -> bool {
        self.0.try_send(Out::Close).is_ok()
    }
}

/// How fast one connection may send: [`RATE`] lines a second, with [`BURST`] to spare.
#[derive(Debug)]
pub(super) struct RateLimit {
    tokens: f64,
    at: Instant,
}

impl RateLimit {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            tokens: BURST,
            at: now,
        }
    }

    /// Spends a line's worth; `false` once the connection sends faster than it may.
    pub(super) fn allow(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.at).as_secs_f64();
        self.at = now;
        self.tokens = (self.tokens + elapsed * RATE).min(BURST);
        let allowed = self.tokens >= 1.0;
        if allowed {
            self.tokens -= 1.0;
        }
        allowed
    }
}

fn writer(runtime: &Handle, mut sender: PartySender) -> (Queue, JoinHandle<()>) {
    let (lines, mut receiver) = Queue::new();
    let task = runtime.spawn(async move {
        while let Some(out) = receiver.recv().await {
            match out {
                Out::Line(line) => {
                    if sender.send(&line).await.is_err() {
                        return;
                    }
                }
                Out::Close => break,
            }
        }
        sender.finish(GRACE).await;
    });
    (lines, task)
}

/// Lines from one connection, then `None` once it ends, breaks, or sends faster than `limit`
/// allows.
fn reader<T: Copy + Send + 'static>(
    runtime: &Handle,
    mut receiver: PartyReceiver,
    tag: T,
    mut limit: Option<RateLimit>,
    lines: UnboundedSender<(T, Option<String>)>,
) -> JoinHandle<()> {
    runtime.spawn(async move {
        while let Ok(Some(line)) = receiver.recv().await {
            if limit
                .as_mut()
                .is_some_and(|limit| !limit.allow(Instant::now()))
            {
                trace(|| "peer over its rate".into());
                break;
            }
            if lines.send((tag, Some(line))).is_err() {
                return;
            }
        }
        let _ = lines.send((tag, None));
    })
}

/// Hands over connections once their handshake is done, each with its slot among
/// [`MAX_PEERS`]. While every slot is taken, newcomers are refused before any handshake.
async fn acceptor(
    endpoint: PartyEndpoint,
    opened: UnboundedSender<(PartyConn, OwnedSemaphorePermit)>,
) {
    let slots = Arc::new(Semaphore::new(MAX_PEERS));
    let mut handshakes = JoinSet::new();
    loop {
        tokio::select! {
            joining = endpoint.accept() => {
                let Some(joining) = joining else {
                    return;
                };
                match slots.clone().try_acquire_owned() {
                    Ok(slot) => {
                        handshakes.spawn(async move {
                            joining.handshake().await.map(|conn| (conn, slot))
                        });
                    }
                    Err(_) => joining.refuse(),
                }
            }
            Some(done) = handshakes.join_next() => {
                if let Ok(Ok(peer)) = done
                    && opened.send(peer).is_err()
                {
                    return;
                }
            }
        }
    }
}

struct Peer {
    /// The remote endpoint, to keep one that was turned away from knocking straight back.
    remote: String,
    out: Queue,
    path: PartyPath,
    member: Option<u32>,
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
    /// Gone with the peer, so work queued for them is left undone.
    here: Arc<()>,
    _slot: OwnedSemaphorePermit,
}

/// The host's files, each streamed for as long as it is held here.
#[derive(Default)]
struct Files {
    /// The one friends stream.
    on: Option<HostMedia>,
    /// One that got ready since. Until the party moves on to it, friends keep the other.
    next: Option<HostMedia>,
}

impl Files {
    fn ready(&mut self, media: HostMedia) -> SharedInfo {
        let info = media.info();
        self.next = Some(media);
        info
    }

    /// The party watches `shared` from now on. Returns the file if it was only ready until now.
    fn watch(&mut self, shared: Option<SharedInfo>) -> Option<&HostMedia> {
        let media = (self.next).take_if(|media| Some(media.info()) == shared)?;
        Some(self.on.insert(media))
    }

    fn let_go(&mut self, info: SharedInfo) {
        for file in [&mut self.on, &mut self.next] {
            file.take_if(|media| media.info() == info);
        }
    }

    fn set_limit(&self, limit: Option<u64>) {
        for media in self.on.iter().chain(&self.next) {
            media.set_limit(limit);
        }
    }
}

/// How long someone's connection must stay on a relay before anyone hears of it: most start
/// there and find a direct way within seconds.
const RELAYED_AFTER: Duration = Duration::from_secs(8);
/// Addon links the host resolves at once for friends to borrow.
const MINTS: usize = 2;

/// Whose connections have stayed on a relay, by roster id.
#[derive(Debug, Default)]
struct Relayed(BTreeMap<u32, Instant>);

impl Relayed {
    /// Takes in how everyone is connected now. Someone not named is gone.
    fn look(&mut self, now: Instant, paths: impl Iterator<Item = (u32, PathKind)>) -> Vec<u32> {
        let on_relay = paths
            .filter(|(_, kind)| *kind == PathKind::Relayed)
            .map(|(id, _)| (id, self.0.get(&id).copied().unwrap_or(now)))
            .collect();
        self.0 = on_relay;
        (self.0.iter())
            .filter(|(_, since)| now.duration_since(**since) >= RELAYED_AFTER)
            .map(|(&id, _)| id)
            .collect()
    }
}

/// A file link found for one friend, or `None` when the host's link led to none.
type Minted = (ConnId, u64, HostLink, Option<url::Url>);

/// Waits for a turn, then does `work` only if whoever it is for is still connected.
async fn in_turn<T>(
    turns: Arc<Semaphore>,
    here: Weak<()>,
    work: impl Future<Output = T>,
) -> Option<T> {
    let _turn = turns.acquire_owned().await;
    if here.strong_count() == 0 {
        return None;
    }
    Some(work.await)
}

struct Host {
    session: HostSession,
    codes: Codes,
    /// Endpoints turned away or left unanswered at the door, until they may knock again.
    turned_away: BTreeMap<String, Instant>,
    view: PartyView,
    events: Events,
    peers: BTreeMap<ConnId, Peer>,
    /// Writers of dropped peers, still saying goodbye.
    closing: Vec<JoinHandle<()>>,
    origin: Instant,
    /// The host's own player: state, position, and when it said so.
    local: Option<(MemberState, f64, i64)>,
    /// A start stamped ahead, until the host's own player makes it.
    start: Option<PlaybackState>,
    files: Files,
    /// The shared file the party was told to watch.
    watched: Option<SharedInfo>,
    /// Whom the host lets stream, whichever file it shares.
    permissions: Permissions,
    /// Which file was asked for last, so one that got ready late is let go.
    share_ask: u64,
    started: UnboundedSender<(u64, Result<HostMedia, ShareError>)>,
    downs: UnboundedSender<(ConnId, MediaDown)>,
    minted: UnboundedSender<Minted>,
    minting: Arc<Semaphore>,
    relayed: Relayed,
}

impl Host {
    async fn run(
        store: Option<Arc<Store>>,
        name: String,
        settings: HostSettings,
        sync: PartySync,
        mut inputs: UnboundedReceiver<Input>,
        mut events: Events,
    ) {
        let mut view = PartyView::new(
            Role::Host {
                invite: None,
                settings,
            },
            Link::Starting,
        );
        view.anyone_controls = settings.anyone_controls;
        view.sync = sync;
        events.view(&view);
        let started = async {
            let endpoint = bind(store.as_deref()).await?;
            let secret = PartySecret::generate()?;
            let invite = endpoint.invite(&secret).await?;
            Ok::<_, TransportError>((endpoint, secret, invite))
        };
        let (endpoint, secret, invite) = match started.await {
            Ok(started) => started,
            Err(error) => {
                trace(|| format!("host failed {error:?}"));
                view.link = Link::Ended(EndReason::Failed(error));
                events.view(&view);
                return;
            }
        };
        view.role = Role::Host {
            invite: Some(InviteLink(invite)),
            settings,
        };
        view.link = Link::Live;
        trace(|| "host live".into());
        let (issued, mut issues) = unbounded_channel();
        let (started, mut files) = unbounded_channel();
        let (downs, mut downloads) = unbounded_channel();
        let (minted, mut mints) = unbounded_channel();
        let mut host = Host {
            session: HostSession::new(name, secret, settings),
            codes: Codes::new(endpoint.clone(), issued),
            turned_away: BTreeMap::new(),
            view,
            events,
            peers: BTreeMap::new(),
            closing: Vec::new(),
            origin: Instant::now(),
            local: None,
            start: None,
            files: Files::default(),
            watched: None,
            permissions: Permissions::default(),
            share_ask: 0,
            started,
            downs,
            minted,
            minting: Arc::new(Semaphore::new(MINTS)),
            relayed: Relayed::default(),
        };
        host.new_code();
        host.events.view(&host.view);
        let runtime = Handle::current();
        let (opened, mut accepted) = unbounded_channel();
        let acceptor = runtime.spawn(acceptor(endpoint.clone(), opened));
        let (lines, mut incoming) = unbounded_channel::<(ConnId, Option<String>)>();
        let mut next_conn = 0u32;
        let mut tick = tokio::time::interval(TICK);
        loop {
            tokio::select! {
                input = inputs.recv() => match input {
                    Some(input) => host.input(input),
                    None => break,
                },
                Some((conn, slot)) = accepted.recv() => {
                    let remote = conn.remote_id();
                    if host.cooling(&remote) {
                        trace(|| "host ignores a knock turned away".into());
                        continue;
                    }
                    let id = ConnId(next_conn);
                    next_conn = next_conn.wrapping_add(1);
                    let (sender, receiver) = conn.split();
                    let path = sender.path_handle();
                    let (out, writer) = writer(&runtime, sender);
                    let limit = Some(RateLimit::new(Instant::now()));
                    let reader = reader(&runtime, receiver, id, limit, lines.clone());
                    host.peers.insert(id, Peer { remote: remote.clone(), out, path, member: None, reader, writer, here: Arc::default(), _slot: slot });
                    host.handle(HostInput::Connected { conn: id, remote });
                }
                Some((conn, line)) = incoming.recv() => match line.map(|line| decode_up(&line)) {
                    Some(Ok(msg)) => {
                        if let panorama_core::party::Up::Report { state, position, .. } = &msg {
                            trace(|| {
                                format!(
                                    "member report conn={} state={state:?} pos={position:.3}",
                                    conn.0
                                )
                            });
                        }
                        host.handle(HostInput::Message { conn, msg });
                    }
                    Some(Err(_)) => {
                        host.handle(HostInput::Disconnected { conn });
                        host.drop_peer(conn);
                    }
                    None => {
                        if host.peers.contains_key(&conn) {
                            host.handle(HostInput::Disconnected { conn });
                            host.drop_peer(conn);
                        }
                    }
                },
                Some((epoch, issued)) = issues.recv() => host.issued(epoch, issued),
                Some((ask, started)) = files.recv() => host.shared(ask, started),
                Some((conn, id, link, lent)) = mints.recv() => {
                    trace(|| format!("host found a link to lend conn={} ok={}", conn.0, lent.is_some()));
                    let lent = lent.map(Hidden);
                    host.handle(HostInput::Lendable {
                        conn,
                        id,
                        link,
                        lent,
                    });
                }
                Some((conn, msg)) = downloads.recv() => {
                    if host.send(conn, &Down::Media { msg }).is_err() {
                        host.drop_peer(conn);
                        host.handle(HostInput::Disconnected { conn });
                    }
                }
                () = wake(host.origin, host.start.map(|start| start.anchor_host_ms)) => {
                    if let Some(start) = host.start.take() {
                        host.apply(host.now(), start);
                    }
                }
                _ = tick.tick() => {
                    host.measure_paths();
                    if host.codes.lapsed() {
                        trace(|| "host code lapsed".into());
                        host.replace_code();
                    }
                    host.handle(HostInput::Tick);
                    host.refresh_rows();
                    host.report();
                    host.closing.retain(|writer| !writer.is_finished());
                }
            }
            host.events.view(&host.view);
        }
        host.files = Files::default();
        host.handle(HostInput::End);
        host.view.link = Link::Ended(EndReason::Left);
        host.events.view(&host.view);
        acceptor.abort();
        for conn in host.peers.keys().copied().collect::<Vec<_>>() {
            host.drop_peer(conn);
        }
        let revoked = host.codes.retire();
        for writer in std::mem::take(&mut host.closing) {
            let _ = tokio::time::timeout(GRACE + Duration::from_secs(1), writer).await;
        }
        if let Some(revoked) = revoked {
            let _ = tokio::time::timeout(REVOKE_WAIT, revoked).await;
        }
        endpoint.close().await;
        trace(|| "host closed".into());
    }

    fn now(&self) -> i64 {
        self.origin.elapsed().as_millis() as i64
    }

    fn input(&mut self, input: Input) {
        let now = self.now();
        match input {
            Input::Local(action) => {
                trace(|| format!("host local {action:?}"));
                self.handle(HostInput::Local(action));
            }
            Input::Report {
                state,
                position,
                duration,
            } => {
                trace(|| format!("report state={state:?} pos={position:.3}"));
                self.local = Some((state, position, now));
                self.handle(HostInput::LocalReport {
                    state,
                    position,
                    duration,
                });
            }
            Input::Media { media, at, link } => {
                trace(|| {
                    format!(
                        "host media film={} video={} at={at:.3}",
                        media.film_id, media.video_id
                    )
                });
                self.watched = media.shared;
                if let Some(file) = self.files.watch(media.shared) {
                    for (conn, peer) in &self.peers {
                        if let Some(member_id) = peer.member {
                            file.joined(*conn, member_id, peer.remote.clone());
                        }
                    }
                }
                self.handle(HostInput::SetMedia { media, at, link });
            }
            Input::Share { ask, path, limit } => self.share(ask, path.0, limit),
            Input::ShareLimit(limit) => self.files.set_limit(limit),
            Input::Unshare(info) => self.files.let_go(info),
            Input::AllowStream { member_id, allowed } => {
                trace(|| format!("host streams to member_id={member_id} {allowed}"));
                if let Some(media) = &self.files.on {
                    media.allow(member_id, allowed);
                }
                self.refresh_rows();
            }
            Input::Health(health) => self.handle(HostInput::LocalHealth(health)),
            Input::StartAnyway => self.handle(HostInput::StartAnyway),
            Input::PlayOn => {
                trace(|| "host plays on".into());
                self.handle(HostInput::PlayOn);
            }
            Input::Start => {
                trace(|| "host start".into());
                self.handle(HostInput::Start);
            }
            Input::Stop => {
                trace(|| "host stop".into());
                self.watched = None;
                self.handle(HostInput::Stop);
            }
            Input::Settings(settings) => {
                if let Role::Host {
                    settings: shown, ..
                } = &mut self.view.role
                {
                    *shown = settings;
                }
                self.view.anyone_controls = settings.anyone_controls;
                self.handle(HostInput::Settings(settings));
            }
            Input::Tracks(tracks) => {
                trace(|| format!("host tracks {tracks:?}"));
                self.handle(HostInput::Tracks(tracks));
            }
            Input::Sync(sync) => self.view.sync = sync,
            Input::Heard(batch) => self.handle(HostInput::Heard(batch)),
            Input::Admit(conn) => {
                trace(|| format!("host admits conn={}", conn.0));
                self.handle(HostInput::Admit { conn });
            }
            Input::TurnAway(conn) => {
                trace(|| format!("host turns away conn={}", conn.0));
                self.handle(HostInput::TurnAway { conn });
            }
            Input::NewCode => {
                trace(|| "host new code".into());
                self.replace_code();
            }
            Input::Release { .. }
            | Input::Offset(_)
            | Input::Listen { .. }
            | Input::Detour
            | Input::NoWait(_)
            | Input::Addons(_)
            | Input::Background(_)
            | Input::Problem(_)
            | Input::Take { .. }
            | Input::Resume(_)
            | Input::Renew { .. }
            | Input::Resumed { .. }
            | Input::Reopened => {}
        }
    }

    /// Opens the file off the party's own loop, which friends' messages keep running through.
    fn share(&mut self, ask: u64, path: PathBuf, limit: Option<u64>) {
        self.share_ask = ask;
        let (started, downs) = (self.started.clone(), self.downs.clone());
        let permissions = self.permissions.clone();
        tokio::spawn(async move {
            let ready = async {
                let file = tokio::task::spawn_blocking(move || SharedFile::open(&path))
                    .await
                    .map_err(|_| ShareError::Setup(MediaSetupError))?
                    .map_err(ShareError::File)?;
                let media = HostMedia::start(file, MediaNetwork::Direct, permissions, downs)
                    .await
                    .map_err(ShareError::Setup)?;
                media.set_limit(limit);
                Ok(media)
            };
            let _ = started.send((ask, ready.await));
        });
    }

    /// The file asked for is ready. Nobody hears of it until the host's lobby announces it.
    fn shared(&mut self, ask: u64, started: Result<HostMedia, ShareError>) {
        if ask != self.share_ask {
            return;
        }
        let shared = started.map(|media| self.files.ready(media));
        trace(|| format!("host shares a file ok={}", shared.is_ok()));
        self.events.send(Event::Shared(ask, shared));
    }

    /// Queues `msg` for `conn`; an error means it stopped reading.
    fn send(&self, conn: ConnId, msg: &Down) -> Result<(), Stalled> {
        self.peers
            .get(&conn)
            .map_or(Ok(()), |peer| peer.out.line(encode(msg)))
    }

    fn handle(&mut self, input: HostInput) {
        let now = self.now();
        let mut stalled_peers = Vec::new();
        for output in self.session.handle(now, input) {
            match output {
                HostOutput::Send { conn, msg } => {
                    if let Down::Bye {
                        reason: ByeReason::Denied | ByeReason::Unanswered,
                    } = msg
                        && let Some(peer) = self.peers.get(&conn)
                    {
                        self.turned_away
                            .insert(peer.remote.clone(), Instant::now() + KNOCK_COOLDOWN);
                    }
                    if let Down::Welcome { member_id } = msg
                        && let Some(peer) = self.peers.get_mut(&conn)
                    {
                        trace(|| format!("host welcomed member_id={member_id}"));
                        peer.member = Some(member_id);
                        if let Some(media) = &self.files.on {
                            media.joined(conn, member_id, peer.remote.clone());
                        }
                    }
                    if self.send(conn, &msg).is_err() {
                        trace(|| "peer stopped reading".into());
                        stalled_peers.push(conn);
                    }
                }
                HostOutput::Drop { conn } => self.drop_peer(conn),
                HostOutput::Mint { conn, id, link } => self.mint(conn, id, link),
                HostOutput::Apply(playback) => self.apply(now, playback),
                HostOutput::Roster(members) => self.roster(members),
                HostOutput::Notice(notice) => {
                    trace(|| format!("notice {:?}", notice.kind));
                    self.view.notify(notice);
                }
                HostOutput::Knocks(knocks) => self.view.knocks = knocks,
                HostOutput::Media { conn, msg } => {
                    if let Some(media) = &self.files.on {
                        media.message(conn, &msg);
                    }
                }
            }
        }
        self.view.gate = Some(self.session.gate());
        self.view.wants_sound = self.session.wants_sound();
        self.view.resumes = self.session.resumes_by_itself(now);
        self.view.can_play_on = self.session.can_play_on(now);
        self.view.waits_for_slow = self.session.waits_for_slow();
        for conn in stalled_peers {
            if self.peers.contains_key(&conn) {
                self.drop_peer(conn);
                self.handle(HostInput::Disconnected { conn });
            }
        }
    }

    /// Follows the host's own link to the file link behind it, one for `conn` alone.
    fn mint(&self, conn: ConnId, id: u64, link: HostLink) {
        let Some(peer) = self.peers.get(&conn) else {
            return;
        };
        let here = Arc::downgrade(&peer.here);
        let (minted, minting) = (self.minted.clone(), Arc::clone(&self.minting));
        tokio::spawn(async move {
            let lookup = panorama_core::party::lendable(&link);
            if let Some(lent) = in_turn(minting, here, lookup).await {
                let _ = minted.send((conn, id, link, lent));
            }
        });
    }

    /// Whether `remote` was turned away at the door too recently to knock again.
    fn cooling(&mut self, remote: &str) -> bool {
        let now = Instant::now();
        self.turned_away.retain(|_, until| *until > now);
        self.turned_away.contains_key(remote)
    }

    /// Asks the invite service for a room code. The full invite works meanwhile, and on its
    /// own if the service never answers.
    fn new_code(&mut self) {
        self.view.code = Some(ShortCode::Creating);
        self.codes.create();
    }

    fn replace_code(&mut self) {
        self.codes.retire();
        self.handle(HostInput::Code(None));
        self.new_code();
    }

    /// The service's answer. One for a code already retired is revoked at once.
    fn issued(&mut self, epoch: u64, issued: Result<Issued, ServiceError>) {
        if epoch != self.codes.epoch() {
            if let Ok(stale) = issued {
                self.codes.revoke(stale);
            }
            return;
        }
        match issued {
            Ok(issued) => {
                trace(|| "host code ready".into());
                self.view.code = Some(ShortCode::Ready(issued.code));
                self.handle(HostInput::Code(Some(issued.code)));
                self.codes.held = Some((issued, Instant::now()));
            }
            Err(error) => {
                trace(|| format!("host code failed {error:?}"));
                self.view.code = Some(ShortCode::Unavailable);
            }
        }
    }

    /// Moves the host's own player onto the party's timeline, seeking only when it is off. It
    /// waits paused for a start stamped ahead, as every friend does.
    fn apply(&mut self, now: i64, playback: PlaybackState) {
        let early = playback.starts_after(now);
        self.start = early.then_some(playback);
        let expected = playback.expected_at(now);
        let here = self.local.map(|(state, position, at)| {
            if state == MemberState::Playing {
                position + (now - at) as f64 / 1000.0
            } else {
                position
            }
        });
        if here.is_none_or(|here| (here - expected).abs() > HOST_SLACK) {
            self.events.player(Command::Seek(expected));
        }
        self.events
            .player(Command::SetPaused(!playback.playing || early));
    }

    fn roster(&mut self, members: Vec<MemberView>) {
        self.view.roster = members
            .into_iter()
            .map(|member| RosterRow {
                member,
                path: None,
                stream: None,
            })
            .collect();
        self.refresh_rows();
    }

    fn report(&self) {
        let guests = self.view.roster.iter().filter(|row| !row.member.is_host);
        self.events
            .reports
            .party(report::Party::new(true, guests.map(|row| row.path)));
    }

    /// Tells the session how far each friend is, so a start reaches all of them in time.
    fn measure_paths(&mut self) {
        let paths = self.peers.iter().filter(|(_, peer)| peer.member.is_some());
        let trips = paths
            .filter_map(|(conn, peer)| {
                let rtt_ms = i64::try_from(peer.path.get()?.rtt.as_millis()).ok()?;
                Some(HostInput::RoundTrip {
                    conn: *conn,
                    rtt_ms,
                })
            })
            .collect::<Vec<_>>();
        for trip in trips {
            self.handle(trip);
        }
    }

    /// What each row shows beside the roster itself: the connection's path and the streaming. The
    /// health goes out on its own, so a new figure doesn't redraw everything that shows the party.
    fn refresh_rows(&mut self) {
        let now = self.now();
        let heard = self
            .session
            .health(now)
            .map(|(id, health, age_ms)| {
                let at = self.origin + Duration::from_millis((now - age_ms).max(0) as u64);
                (id, HeardHealth { health, at })
            })
            .collect();
        self.events.health(heard);
        let viewers = self
            .files
            .on
            .as_ref()
            .filter(|media| self.watched == Some(media.info()))
            .map(HostMedia::viewers)
            .unwrap_or_default();
        for row in &mut self.view.roster {
            row.stream = viewers
                .iter()
                .find(|viewer| viewer.member_id == row.member.member_id)
                .copied();
            row.path = self
                .peers
                .values()
                .find(|peer| peer.member == Some(row.member.member_id) && !row.member.is_host)
                .and_then(|peer| peer.path.get())
                .map(|status| status.kind);
        }
        let paths = (self.view.roster.iter())
            .filter_map(|row| Some((row.member.member_id, row.path?)))
            .collect::<Vec<_>>();
        self.view.relayed = self.relayed.look(Instant::now(), paths.into_iter());
    }

    fn drop_peer(&mut self, conn: ConnId) {
        if let Some(media) = &self.files.on {
            media.left(conn);
        }
        if let Some(peer) = self.peers.remove(&conn) {
            peer.reader.abort();
            if !peer.out.close() {
                peer.writer.abort();
            }
            self.closing.push(peer.writer);
        }
    }
}

/// The host's room codes. Each request carries an epoch, so an answer for a code already
/// retired is told apart and revoked.
struct Codes {
    service: Option<InviteService>,
    /// Asked for its ticket at each new code, so a code follows the endpoint's current relay.
    endpoint: PartyEndpoint,
    /// Shared with requests on their way, so one that answers after the party ended, or
    /// after a newer code, revokes what it got by itself.
    epoch: Arc<AtomicU64>,
    /// The code in use, and since when.
    held: Option<(Issued, Instant)>,
    issued: UnboundedSender<(u64, Result<Issued, ServiceError>)>,
}

impl Codes {
    fn new(
        endpoint: PartyEndpoint,
        issued: UnboundedSender<(u64, Result<Issued, ServiceError>)>,
    ) -> Self {
        Self {
            service: InviteService::new().ok(),
            endpoint,
            epoch: Arc::new(AtomicU64::new(0)),
            held: None,
            issued,
        }
    }

    fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    fn create(&mut self) {
        let epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let issued = self.issued.clone();
        let Some(service) = self.service.clone() else {
            let _ = issued.send((epoch, Err(ServiceError::Unavailable)));
            return;
        };
        let ticket = self.endpoint.ticket();
        let current = Arc::clone(&self.epoch);
        tokio::spawn(async move {
            let answer = service.create(&ticket).await;
            if current.load(Ordering::SeqCst) != epoch {
                if let Ok(stale) = answer {
                    let _ = service.revoke(stale.code, &stale.revoke).await;
                }
                return;
            }
            let _ = issued.send((epoch, answer));
        });
    }

    /// Whether the service has let the code held now go, so a party open for long needs another.
    fn lapsed(&self) -> bool {
        (self.held.as_ref()).is_some_and(|(issued, since)| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |now| now.as_secs());
            lapsed(issued.expires_at, now, since.elapsed())
        })
    }

    /// Forgets the code held now, here and at the service, and any still on its way.
    fn retire(&mut self) -> Option<JoinHandle<()>> {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        let (held, _) = self.held.take()?;
        self.revoke(held)
    }

    fn revoke(&self, issued: Issued) -> Option<JoinHandle<()>> {
        let service = self.service.clone()?;
        Some(tokio::spawn(async move {
            let _ = service.revoke(issued.code, &issued.revoke).await;
        }))
    }
}

/// Whether a code that ends at `expires_at`, in Unix seconds, is over. This computer's clock may
/// be wrong, so one just issued never is.
fn lapsed(expires_at: u64, now: u64, held: Duration) -> bool {
    now >= expires_at && held >= CODE_SHOWN
}

/// A file agreed to, and for which time.
type Asked = (SharedInfo, u64);

/// Why a member never reached the host.
enum Unreached {
    Transport(TransportError),
    Service(ServiceError),
}

impl From<TransportError> for Unreached {
    fn from(error: TransportError) -> Self {
        Self::Transport(error)
    }
}

async fn run_member(
    store: Option<Arc<Store>>,
    name: String,
    join: Join,
    sync: PartySync,
    mut inputs: UnboundedReceiver<Input>,
    mut events: Events,
) {
    let mut view = PartyView::new(Role::Member, Link::Starting);
    view.sync = sync;
    events.view(&view);
    // Kept to be closed if joining fails or is given up part way.
    let mut bound = None::<PartyEndpoint>;
    let connected = async {
        let endpoint = bind(store.as_deref()).await?;
        bound = Some(endpoint.clone());
        view.link = Link::Connecting;
        events.view(&view);
        let (conn, session, ticket) = match &join {
            Join::Invite(invite) => (
                endpoint.connect(invite).await?,
                MemberSession::new(name, invite.secret.clone()),
                None,
            ),
            Join::Code(code) => {
                let service = InviteService::new().map_err(Unreached::Service)?;
                let ticket = service.resolve(*code).await.map_err(Unreached::Service)?;
                let addr = parse_ticket(&ticket)
                    .map_err(|_| Unreached::Service(ServiceError::Unavailable))?;
                (
                    endpoint.dial(addr).await?,
                    MemberSession::with_code(name, *code),
                    Some(ticket),
                )
            }
        };
        Ok::<_, Unreached>((endpoint, conn, session, ticket))
    };
    // Leaving closes `inputs`; until then, what arrives waits for the session to start.
    let mut early = Vec::new();
    let left = async {
        while let Some(input) = inputs.recv().await {
            early.push(input);
        }
    };
    let outcome = tokio::select! {
        outcome = connected => Some(outcome),
        () = left => None,
    };
    let (endpoint, conn, session, ticket) = match outcome {
        Some(Ok(connected)) => connected,
        None => {
            if let Some(endpoint) = bound {
                endpoint.close().await;
            }
            trace(|| "member left while joining".into());
            view.link = Link::Ended(EndReason::Left);
            events.view(&view);
            return;
        }
        Some(Err(error)) => {
            if let Some(endpoint) = bound {
                endpoint.close().await;
            }
            view.link = Link::Ended(match error {
                Unreached::Transport(error) => {
                    trace(|| format!("member failed {error:?}"));
                    EndReason::Failed(error)
                }
                Unreached::Service(error) => {
                    trace(|| format!("member code failed {error:?}"));
                    EndReason::Code(error)
                }
            });
            events.view(&view);
            return;
        }
    };
    let runtime = Handle::current();
    let (sender, receiver) = conn.split();
    let path = sender.path_handle();
    let (out, writer_task) = writer(&runtime, sender);
    let (lines, mut incoming) = unbounded_channel::<((), Option<String>)>();
    let reader_task = reader(&runtime, receiver, (), None, lines);
    let (taken, mut files) = unbounded_channel();
    let mut member = Member {
        session,
        ticket,
        view,
        events,
        out,
        origin: Instant::now(),
        done: false,
        receiving: None,
        agreed: None,
        wanted: None,
        taken,
        reach: None,
        film: None,
        renewing: Vec::new(),
        relayed: Relayed::default(),
    };
    member.handle(MemberInput::Start);
    for input in early {
        member.input(input);
    }
    let mut tick = tokio::time::interval(TICK);
    while !member.done {
        tokio::select! {
            input = inputs.recv() => match input {
                Some(input) => member.input(input),
                None => {
                    member.handle(MemberInput::Leave);
                    member.end(EndReason::Left);
                }
            },
            Some(((), line)) = incoming.recv() => match line.map(|line| decode_down(&line)) {
                Some(Ok(msg)) => member.handle(MemberInput::Down(msg)),
                Some(Err(_)) | None => {
                    member.handle(MemberInput::Leave);
                    member.end(EndReason::Lost);
                }
            },
            () = wake(member.origin, member.session.wake_at(member.now())) => {
                member.handle(MemberInput::Tick);
            }
            Some((asked, taken)) = files.recv() => member.taken(asked, taken),
            msg = up_next(member.receiving.clone()) => member.send(&Up::Media { msg }),
            _ = tick.tick() => {
                member.handle(MemberInput::Tick);
                member.watch_stream();
                let kind = path.get().map(|status| status.kind);
                for row in &mut member.view.roster {
                    row.path = if row.member.is_host { kind } else { None };
                }
                member.look_at_paths();
                member.events.reports.party(report::Party {
                    drift: member.session.drift(),
                    ..report::Party::new(false, [kind])
                });
            }
        }
        member.events.view(&member.view);
    }
    if let Some(receiving) = &member.receiving {
        receiving.media.dropped();
    }
    reader_task.abort();
    if !member.out.close() {
        writer_task.abort();
    }
    let _ = tokio::time::timeout(GRACE + Duration::from_secs(1), writer_task).await;
    endpoint.close().await;
    trace(|| "member closed".into());
}

struct Member {
    session: MemberSession,
    /// The host's ticket, when found by room code: with the secret the host hands over, the
    /// full invite to rejoin with.
    ticket: Option<String>,
    view: PartyView,
    events: Events,
    out: Queue,
    origin: Instant,
    done: bool,
    /// The host's file, once this person agreed to stream it.
    receiving: Option<Arc<Receiving>>,
    /// The file agreed to before the host let this person in. Set up once they are.
    agreed: Option<(Asked, Uploads)>,
    /// The file agreed to and still being set up.
    wanted: Option<Asked>,
    taken: UnboundedSender<(Asked, Result<Receiving, MediaSetupError>)>,
    /// Whether the file could be reached, was refused, and had no way here from the start, when
    /// the interface last heard.
    reach: Option<(bool, bool, bool)>,
    /// The film and video the host plays, as this person was last told to open them.
    film: Option<(String, String)>,
    /// Who waits for another lent link to it.
    renewing: Vec<UnboundedSender<Option<SharedLink>>>,
    relayed: Relayed,
}

impl Member {
    fn look_at_paths(&mut self) {
        let paths = (self.view.roster.iter())
            .filter_map(|row| Some((row.member.member_id, row.path?)))
            .collect::<Vec<_>>();
        self.view.relayed = self.relayed.look(Instant::now(), paths.into_iter());
    }

    /// Asks the host for another link to `film`, once for all who wait for one. A player still
    /// on the film before gets none: a link to this one is no use to it.
    fn renew(&mut self, film: (String, String), answer: UnboundedSender<Option<SharedLink>>) {
        if self.film.as_ref() != Some(&film) {
            let _ = answer.send(None);
            return;
        }
        self.renewing.retain(|waiting| !waiting.is_closed());
        self.renewing.push(answer);
        if self.renewing.len() == 1 {
            trace(|| "member asks for another link".into());
            self.handle(MemberInput::Renew);
        }
    }

    fn renewed(&mut self, link: Option<&SharedLink>) {
        for waiting in self.renewing.drain(..) {
            let _ = waiting.send(link.cloned());
        }
    }

    /// The host moved on, so nobody waits for a link to the film before.
    fn moves_to(&mut self, film: Option<(String, String)>) {
        self.film = film;
        self.renewed(None);
    }

    fn take(&mut self, asked: Asked, uploads: Uploads) {
        let Some(me) = self.view.me else {
            self.agreed = Some((asked, uploads));
            return;
        };
        self.receiving = None;
        self.wanted = Some(asked);
        let taken = self.taken.clone();
        tokio::spawn(async move {
            let _ = taken.send((asked, Receiving::start(asked.0, me, uploads).await));
        });
    }

    /// The file agreed to is set up. One the host moved on from meanwhile, or an earlier try at
    /// the same one, is let go.
    fn taken(&mut self, asked: Asked, taken: Result<Receiving, MediaSetupError>) {
        if self.wanted.take_if(|wanted| *wanted == asked).is_none() {
            return;
        }
        trace(|| format!("member takes the file ok={}", taken.is_ok()));
        let taken = taken.map(Arc::new);
        self.receiving = taken.as_ref().ok().cloned();
        self.reach = None;
        self.events.send(Event::Taken(asked.0, asked.1, taken));
    }

    /// Keeps the file only while the host plays it.
    fn keep_file(&mut self, playing: Option<SharedInfo>) {
        self.receiving
            .take_if(|receiving| Some(receiving.info) != playing);
        self.wanted.take_if(|(wanted, _)| Some(*wanted) != playing);
        self.agreed
            .take_if(|((agreed, _), _)| Some(*agreed) != playing);
    }

    /// Tells the interface when the file became reachable, unreachable or refused.
    fn watch_stream(&mut self) {
        let reach = self.receiving.as_ref().map(|receiving| {
            (
                receiving.media.reachable(),
                receiving.media.revoked(),
                receiving.no_way(),
            )
        });
        if self.reach != reach {
            self.reach = reach;
            trace(|| format!("member stream reach={reach:?}"));
            self.events.send(Event::Streaming);
        }
    }

    fn send(&mut self, up: &Up) {
        if self.out.line(encode(up)).is_err() {
            trace(|| "host stopped reading".into());
            self.end(EndReason::Lost);
        }
    }

    fn input(&mut self, input: Input) {
        match input {
            Input::Local(action) if self.view.anyone_controls => {
                trace(|| format!("member request {action:?}"));
                self.handle(MemberInput::Local(action));
            }
            Input::Local(_) => {
                trace(|| "member denied locally".into());
                let by = self.view.host_name();
                self.view.notify(Notice {
                    kind: NoticeKind::Denied,
                    by,
                    at: None,
                });
            }
            Input::Report {
                state,
                position,
                duration,
            } => {
                trace(|| format!("report state={state:?} pos={position:.3}"));
                self.handle(MemberInput::Player {
                    state,
                    position,
                    duration,
                });
            }
            Input::Release {
                matched,
                same_title,
            } => {
                trace(|| format!("member release matched={matched} same_title={same_title}"));
                // Another file opened; the host measures it again.
                self.view.different_length = false;
                self.handle(MemberInput::Release { matched });
                self.handle(MemberInput::SameTitle(same_title));
            }
            Input::Offset(offset) => {
                trace(|| format!("member offset ms={}", offset.millis()));
                self.handle(MemberInput::Offset(offset));
            }
            Input::Listen { on, epoch } => {
                self.view.sound_epoch = epoch;
                trace(|| format!("member listens={on}"));
                self.handle(MemberInput::Listen(on));
            }
            Input::Heard(batch) => self.handle(MemberInput::Heard(batch)),
            Input::Health(health) => self.handle(MemberInput::Health(health)),
            Input::Detour => self.handle(MemberInput::Detour),
            Input::NoWait(on) => {
                trace(|| format!("member asks for no wait={on}"));
                self.handle(MemberInput::NoWait(on));
            }
            Input::Addons(addons) => self.handle(MemberInput::Addons(addons.0)),
            Input::Background(background) => self.handle(MemberInput::Background(background)),
            Input::Problem(problem) => {
                trace(|| format!("member problem {problem:?}"));
                self.handle(MemberInput::Problem(problem));
            }
            Input::Reopened => {
                trace(|| "member reopened".into());
                self.handle(MemberInput::Reopened);
            }
            Input::Resumed {
                state,
                position,
                duration,
            } => {
                trace(|| format!("member resumes state={state:?} pos={position:.3}"));
                self.handle(MemberInput::Resumed {
                    state,
                    position,
                    duration,
                });
            }
            Input::Renew { film, answer } => self.renew(film, answer),
            Input::Sync(sync) => self.view.sync = sync,
            Input::Take {
                info,
                take,
                uploads,
            } => self.take((info, take), uploads),
            Input::Resume(receiving) => self.receiving = Some(receiving),
            Input::Media { .. }
            | Input::Share { .. }
            | Input::ShareLimit(_)
            | Input::Unshare(_)
            | Input::AllowStream { .. }
            | Input::Settings(_)
            | Input::Tracks(_)
            | Input::Start
            | Input::StartAnyway
            | Input::PlayOn
            | Input::Stop
            | Input::Admit(_)
            | Input::TurnAway(_)
            | Input::NewCode => {}
        }
    }

    fn now(&self) -> i64 {
        self.origin.elapsed().as_millis() as i64
    }

    fn handle(&mut self, input: MemberInput) {
        let now = self.now();
        for output in self.session.handle(now, input) {
            match output {
                MemberOutput::Send(up) => self.send(&up),
                MemberOutput::Knocked => {
                    trace(|| "member knocked".into());
                    self.view.link = Link::Knocking;
                }
                MemberOutput::Pass(secret) => {
                    if let Some(ticket) = &self.ticket {
                        trace(|| "member has the invite".into());
                        let link = InviteLink(invite_link(ticket, &secret));
                        self.events.send(Event::Pass(link));
                    }
                }
                MemberOutput::Welcomed { member_id } => {
                    trace(|| format!("member joined member_id={member_id}"));
                    self.view.link = Link::Live;
                    self.view.me = Some(member_id);
                    if let Some(receiving) = &self.receiving {
                        receiving.retry(member_id);
                    }
                    if let Some((asked, uploads)) = self.agreed.take() {
                        self.take(asked, uploads);
                    }
                }
                MemberOutput::Load(media) => {
                    trace(|| {
                        format!(
                            "member load film={} video={}",
                            media.film_id, media.video_id
                        )
                    });
                    self.view.different_length = false;
                    self.keep_file(media.shared);
                    self.moves_to(Some((media.film_id.clone(), media.video_id.clone())));
                    self.events.send(Event::Load(media));
                }
                MemberOutput::Claimed => {
                    trace(|| "member holds the host's addon".into());
                    self.events.send(Event::Claimed);
                }
                MemberOutput::Link(link) => {
                    trace(|| format!("member link borrowed={}", link.borrowed));
                    if link.borrowed {
                        self.renewed(Some(&link));
                    }
                    self.events.send(Event::Link(link));
                }
                MemberOutput::NotLent { later } => {
                    trace(|| format!("member borrows no link later={later}"));
                    self.renewed(None);
                    if !later {
                        self.events.send(Event::NotLent);
                    }
                }
                MemberOutput::SetPaused(paused) => self.events.player(Command::SetPaused(paused)),
                MemberOutput::Seek(to) => self.events.player(Command::Seek(to)),
                MemberOutput::SetSpeed(speed) => self.events.player(Command::SetSpeed(speed)),
                MemberOutput::Controls { anyone_controls } => {
                    self.view.anyone_controls = anyone_controls;
                }
                MemberOutput::Tracks(tracks) => {
                    trace(|| format!("member tracks {tracks:?}"));
                    self.events.send(Event::Tracks(tracks));
                }
                MemberOutput::Gate(gate) => {
                    trace(|| format!("member gate {gate:?}"));
                    self.view.gate = Some(gate);
                }
                MemberOutput::Sound(found) => {
                    trace(|| format!("member sound {found:?}"));
                    self.view.sound = found;
                }
                MemberOutput::Roster(members) => {
                    self.view.roster = members
                        .into_iter()
                        .map(|member| RosterRow {
                            member,
                            path: None,
                            stream: None,
                        })
                        .collect();
                }
                MemberOutput::Notice(notice) => {
                    trace(|| format!("notice {:?}", notice.kind));
                    self.view.different_length |= self.view.measured_apart(&notice);
                    self.view.notify(notice);
                }
                MemberOutput::Media(msg) => {
                    if let Some(receiving) = &self.receiving {
                        receiving.media.message(msg);
                        self.watch_stream();
                    }
                }
                MemberOutput::Stop => {
                    trace(|| "member stop".into());
                    self.keep_file(None);
                    self.moves_to(None);
                    self.events.send(Event::Stop);
                }
                MemberOutput::Ended(reason) => {
                    trace(|| format!("member ended {reason:?}"));
                    self.end(EndReason::Bye(reason));
                }
            }
        }
        self.view.resumes = self.session.resumes_by_itself();
        self.view.no_wait = self.session.no_wait();
        self.view.behind = self.session.behind(now);
    }

    /// The first ending sticks: the host's goodbye, then the stream closing, is a goodbye.
    fn end(&mut self, reason: EndReason) {
        if !self.done {
            self.done = true;
            self.view.link = Link::Ended(reason);
        }
    }
}

/// What a friend's stream of the host's file has to say next, or never without one.
async fn up_next(receiving: Option<Arc<Receiving>>) -> MediaUp {
    match receiving {
        Some(receiving) => receiving.up().await,
        None => std::future::pending().await,
    }
}

/// Resolves `at` milliseconds after `origin`, or never without one.
async fn wake(origin: Instant, at: Option<i64>) {
    match at {
        Some(at) => {
            let after = Duration::from_millis(u64::try_from(at).unwrap_or(0));
            tokio::time::sleep_until((origin + after).into()).await;
        }
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use panorama_core::party::PartyRelease;

    fn info(generation: u64) -> SharedInfo {
        let info = serde_json::json!({ "generation": generation, "size": 5_000_000 });
        serde_json::from_value(info).unwrap()
    }

    const UPLOADS: Uploads = Uploads {
        helps: false,
        limit: None,
    };

    fn plays(shared: SharedInfo, revision: u64) -> MemberInput {
        MemberInput::Down(Down::Load {
            media: PartyMedia {
                film_id: "file".into(),
                kind: Default::default(),
                video_id: "file".into(),
                title: "File".into(),
                release: PartyRelease {
                    cached: None,
                    addon: "file".into(),
                    torrent: None,
                    label: "File".into(),
                    binge_group: None,
                    file_name: None,
                    file_size: None,
                },
                shared: Some(shared),
            },
            revision,
            offer: None,
        })
    }

    #[test]
    fn a_room_code_is_replaced_once_it_ends_but_never_right_away() {
        assert!(!lapsed(1_000, 999, CODE_SHOWN));
        assert!(lapsed(1_000, 1_000, CODE_SHOWN));
        assert!(!lapsed(1_000, 9_999, Duration::ZERO), "a clock far ahead");
    }

    /// A friend whose party connection has yet to be let in.
    fn joining() -> (Member, gpui_mpsc::UnboundedReceiver<Event>, impl Sized) {
        let (sender, events) = gpui_mpsc::unbounded();
        let (out, lines) = Queue::new();
        let (taken, files) = unbounded_channel();
        let secret = PartySecret::generate().unwrap();
        let mut member = Member {
            session: MemberSession::new("Sam".into(), secret),
            ticket: None,
            view: PartyView::new(Role::Member, Link::Connecting),
            events: Events::new(sender, Reports::default()),
            out,
            origin: Instant::now(),
            done: false,
            receiving: None,
            agreed: None,
            wanted: None,
            taken,
            reach: None,
            film: None,
            renewing: Vec::new(),
            relayed: Relayed::default(),
        };
        member.handle(MemberInput::Start);
        (member, events, (lines, files))
    }

    /// A shared file, which any file here does for.
    async fn file() -> HostMedia {
        let file = SharedFile::open(&std::env::current_exe().unwrap()).unwrap();
        let (downs, _) = unbounded_channel();
        HostMedia::start(file, MediaNetwork::Loopback, Permissions::default(), downs)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_link_queued_for_someone_who_left_is_never_looked_up() {
        let turns = Arc::new(Semaphore::new(1));
        let busy = Arc::clone(&turns).acquire_owned().await.unwrap();
        let (stays, leaves) = (Arc::new(()), Arc::new(()));
        let queued = |here: &Arc<()>, found| {
            let (turns, here) = (Arc::clone(&turns), Arc::downgrade(here));
            tokio::spawn(in_turn(turns, here, async move { found }))
        };
        let gone = tokio::spawn(in_turn(
            Arc::clone(&turns),
            Arc::downgrade(&leaves),
            async { panic!("looked up for nobody") },
        ));
        let kept = queued(&stays, 2);
        drop(leaves);
        drop(busy);
        assert_eq!(gone.await.unwrap(), None::<u8>);
        assert_eq!(kept.await.unwrap(), Some(2));
    }

    #[tokio::test]
    async fn a_file_that_opens_too_late_leaves_the_one_friends_stream() {
        let mut files = Files::default();
        let on = |files: &Files| files.on.as_ref().map(HostMedia::info);
        let first = files.ready(file().await);
        assert_eq!(on(&files), None, "nobody was told of it");
        assert!(files.watch(Some(first)).is_some());

        // The film started meanwhile, whether the file got ready before or after that.
        let late = files.ready(file().await);
        assert_eq!(on(&files), Some(first));
        assert!(files.watch(Some(first)).is_none(), "friends joined before");
        files.let_go(late);
        assert_eq!(on(&files), Some(first));
        assert!(files.next.is_none());

        // One the party does move on to takes over.
        let next = files.ready(file().await);
        assert!(files.watch(Some(next)).is_some());
        assert_eq!(on(&files), Some(next));
        files.let_go(next);
        assert_eq!(on(&files), None);
    }

    /// A friend in the party, told to open the shared film 1 by a host that renews links.
    fn borrowing() -> (Member, gpui_mpsc::UnboundedReceiver<Event>, impl Sized) {
        let (mut member, events, open) = joining();
        member.handle(MemberInput::Down(Down::Welcome { member_id: 4 }));
        let support = panorama_core::party::Support::HERE;
        member.handle(MemberInput::Down(Down::Supports { support }));
        member.handle(plays(info(1), 1));
        (member, events, open)
    }

    fn film() -> (String, String) {
        ("file".into(), "file".into())
    }

    fn lends(url: &str) -> MemberInput {
        let line = format!(r#"{{"t":"link","revision":1,"url":"{url}","borrowed":true}}"#);
        MemberInput::Down(decode_down(&line).unwrap())
    }

    #[tokio::test]
    async fn everyone_waiting_for_a_lent_link_gets_the_next_one() {
        let (mut member, _events, _open) = borrowing();
        let (first, mut one) = unbounded_channel();
        let (second, mut two) = unbounded_channel();
        for answer in [first, second] {
            let film = film();
            member.input(Input::Renew { film, answer });
        }
        assert!(one.try_recv().is_err(), "the host has yet to answer");
        member.handle(lends("https://cdn.example/next.mkv"));
        for answers in [&mut one, &mut two] {
            let link = answers.recv().await.flatten().unwrap();
            assert_eq!(link.url.as_str(), "https://cdn.example/next.mkv");
        }
    }

    #[tokio::test]
    async fn a_refused_or_outdated_renewal_fails_at_once() {
        let refused = |later| MemberInput::Down(Down::NotLent { revision: 1, later });
        for (answer_to, gone) in [
            (refused(true), false),
            (refused(false), true),
            (plays(info(2), 2), false),
        ] {
            let (mut member, mut events, _open) = borrowing();
            let (answer, mut answers) = unbounded_channel();
            let film = film();
            member.input(Input::Renew { film, answer });
            // Loads less than two seconds apart wait for each other.
            member.origin -= Duration::from_secs(3);
            member.handle(answer_to);
            assert!(matches!(answers.try_recv(), Ok(None)));
            drop(member);
            let mut told = false;
            while let Some(event) = events.next().await {
                told |= matches!(event, Event::NotLent);
            }
            assert_eq!(told, gone);
        }
        let (mut member, _events, _open) = borrowing();
        let (answer, mut answers) = unbounded_channel();
        let film = ("tt1".into(), "tt1".into());
        member.input(Input::Renew { film, answer });
        assert!(
            matches!(answers.try_recv(), Ok(None)),
            "another film's player"
        );
    }

    #[test]
    fn a_relay_is_worth_a_word_only_once_the_connection_stays_on_it() {
        let start = Instant::now();
        let mut relayed = Relayed::default();
        let mut look = |after: u64, kinds: &[(u32, PathKind)]| {
            relayed.look(start + Duration::from_secs(after), kinds.iter().copied())
        };
        use PathKind::{Direct, Relayed as Relay};
        assert!(look(0, &[(1, Relay), (2, Relay)]).is_empty());
        assert!(look(5, &[(1, Relay), (2, Direct)]).is_empty());
        assert_eq!(look(8, &[(1, Relay), (2, Relay)]), [1]);
        assert_eq!(
            look(13, &[(1, Relay), (2, Relay)]),
            [1],
            "2 found a way first"
        );
        assert!(look(14, &[(1, Direct)]).is_empty());
        assert!(look(20, &[(1, Relay)]).is_empty(), "counted afresh");
    }

    #[tokio::test]
    async fn a_yes_said_while_reconnecting_counts_once_the_host_lets_them_in() {
        let (mut member, _events, _open) = joining();
        member.input(Input::Take {
            info: info(1),
            take: 1,
            uploads: UPLOADS,
        });
        assert_eq!(member.wanted, None, "nobody to tell yet");
        member.handle(MemberInput::Down(Down::Welcome { member_id: 4 }));
        assert_eq!(member.wanted, Some((info(1), 1)));
        member.handle(plays(info(1), 1));
        assert_eq!(member.wanted, Some((info(1), 1)));
    }

    #[tokio::test]
    async fn a_yes_to_a_file_the_host_moved_on_from_is_forgotten() {
        let (mut member, mut events, _open) = joining();
        member.input(Input::Take {
            info: info(1),
            take: 1,
            uploads: UPLOADS,
        });
        member.handle(MemberInput::Down(Down::Welcome { member_id: 4 }));
        member.handle(plays(info(2), 1));
        assert_eq!((member.agreed, member.wanted), (None, None));
        assert!(matches!(events.next().await, Some(Event::Load(_))));
    }

    #[tokio::test]
    async fn an_earlier_try_that_fails_late_leaves_the_next_one_waiting() {
        let (mut member, mut events, _open) = joining();
        member.handle(MemberInput::Down(Down::Welcome { member_id: 4 }));
        for take in [1, 2] {
            member.input(Input::Take {
                info: info(1),
                take,
                uploads: UPLOADS,
            });
        }
        member.taken((info(1), 1), Err(MediaSetupError));
        assert_eq!(member.wanted, Some((info(1), 2)));
        member.taken((info(1), 2), Err(MediaSetupError));
        assert_eq!(member.wanted, None);
        assert!(matches!(
            events.next().await,
            Some(Event::Taken(_, 2, Err(_)))
        ));
    }
}
