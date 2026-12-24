//! Direct connections to the people the host named, kept open for as long as it names them.
use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMode,
    endpoint::{
        Connection, ControllerFactory, IncomingAddr, PortmapperConfig, QuicTransportConfig, presets,
    },
};
use noq_proto::congestion::Bbr3Config;
use tokio::{
    task::{self, AbortHandle, JoinSet},
    time::{Instant, timeout},
};

use super::{
    access::Access,
    node::Node,
    wire::{Card, MAX_ADDRS, Route, usable},
};
use crate::media::lock;

const ALPN: &[u8] = b"panorama/media/1";
/// Chunks one person may ask for at once.
const STREAMS: u32 = 8;
const CONNECT: Duration = Duration::from_secs(10);
/// A route that stops answering is given up on this soon, so chunks come from someone else.
const IDLE: Duration = Duration::from_secs(12);
/// Handshakes at once, beyond the few people there are, before strangers are turned away.
const HANDSHAKES: usize = 16;
/// Friends dialled at once, so a list that keeps changing can't pile dials up.
const DIALS: usize = 16;
const RETRY: [Duration; 5] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(10),
    Duration::from_secs(30),
];
/// Times somebody's new addresses are tried at once before they wait like anyone hard to reach.
/// A machine learns its public address a moment late, and a laptop changes networks.
const MOVES: u32 = 5;
/// How long the spare of two connections stays open for what it still carries.
const SPARE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(500);
/// How soon one person can have their dials start over again, however often they ask.
const REDIAL: Duration = Duration::from_secs(10);
/// Addresses somebody may add once connected, for finding a straighter path. The fewest the
/// library takes: it ignores [`MAX_ADDRS`].
const PATHS: u8 = 8;
const _: () = assert!(PATHS as usize >= MAX_ADDRS);

const REVOKED: u32 = 1;
const SPARED: u32 = 2;

/// Where media connections may go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaNetwork {
    /// Addresses on this machine's networks, and one the router maps if it offers to.
    Direct,
    /// 127.0.0.1 only, for tests.
    Loopback,
}

/// An endpoint for what goes straight from one machine to the other. It asks the relays the party
/// already uses which address the internet sees it at, since friends behind home routers can't
/// reach each other without it. It tells nobody its relay, looks nobody up, and [`straight`]
/// refuses a connection that would go through one. A changed client can still learn a relay
/// address by itself and knock there; the film never goes that way.
pub(super) async fn bind(network: MediaNetwork) -> Option<Endpoint> {
    // The default takes every lost packet for a full line, and a long way loses some anyway.
    bind_paced(network, Arc::new(Bbr3Config::default())).await
}

/// [`bind`], sending as fast as `pace` allows.
pub(super) async fn bind_paced(
    network: MediaNetwork,
    pace: Arc<dyn ControllerFactory + Send + Sync>,
) -> Option<Endpoint> {
    let transport = QuicTransportConfig::builder()
        .congestion_controller_factory(pace)
        .max_concurrent_bidi_streams(STREAMS.into())
        .max_concurrent_uni_streams(0u32.into())
        .max_idle_timeout(IDLE.try_into().ok())
        .max_remote_nat_traversal_addresses(PATHS)
        .build();
    let builder = Endpoint::builder(presets::Minimal)
        .clear_address_lookup()
        .transport_config(transport)
        .alpns(vec![ALPN.to_vec()]);
    let builder = match network {
        MediaNetwork::Direct => builder.relay_mode(RelayMode::Default),
        MediaNetwork::Loopback => builder
            .clear_relay_transports()
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .ok()?
            .portmapper_config(PortmapperConfig::Disabled),
    };
    builder.bind().await.ok()
}

/// Where this endpoint can be reached now. Changes as networks and router mappings do.
pub(super) fn route(endpoint: &Endpoint, network: MediaNetwork) -> Route {
    let mut addrs = match network {
        MediaNetwork::Direct => endpoint.addr().ip_addrs().copied().collect(),
        MediaNetwork::Loopback => endpoint.bound_sockets(),
    };
    addrs.retain(|addr: &SocketAddr| usable(*addr, network));
    Route {
        id: endpoint.id(),
        addrs: spread(addrs),
    }
}

/// As many of `addrs` as may be told, some of each kind: friends elsewhere need a public one,
/// friends at home a private one, and either kind can fill the list by itself.
fn spread(addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let mut seen = HashMap::new();
    let mut ranked = addrs
        .into_iter()
        .map(|addr| {
            let kind = (addr.ip().to_canonical().is_ipv6(), !public(addr));
            let rank = seen.entry(kind).or_insert(0);
            *rank += 1;
            (*rank, kind, addr)
        })
        .collect::<Vec<_>>();
    ranked.sort_unstable();
    ranked.truncate(MAX_ADDRS);
    ranked.into_iter().map(|(_, _, addr)| addr).collect()
}

fn public(addr: SocketAddr) -> bool {
    match addr.ip().to_canonical() {
        // 100.64.0.0/10 is a provider's own network, behind its shared address.
        IpAddr::V4(ip) => {
            !ip.is_private() && !(ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64)
        }
        IpAddr::V6(ip) => !ip.is_unique_local(),
    }
}

/// Whether nothing of `conn` goes through a relay.
fn straight(conn: &Connection) -> bool {
    !conn.paths().iter().any(|path| path.is_relay())
}

pub(super) struct Links {
    endpoint: Endpoint,
    network: MediaNetwork,
    live: Mutex<HashMap<EndpointId, Live>>,
    /// The connection each person's current one replaced, one at most.
    spare: Mutex<HashMap<EndpointId, Live>>,
    redial: Mutex<Redial>,
}

/// Whose dials start over the next time around.
#[derive(Default)]
struct Redial {
    everyone: bool,
    /// By member id.
    some: HashSet<u32>,
    /// When each last had it, for [`REDIAL`].
    had: HashMap<u32, Instant>,
}

struct Live {
    conn: Connection,
    dialled: bool,
    serving: AbortHandle,
}

impl Live {
    fn end(&self, why: u32) {
        self.conn.close(why.into(), b"");
        self.serving.abort();
    }
}

/// When to dial someone again. Kept by member id: a guest makes up its own media keys, and a new
/// one must not count as someone new.
struct Dialling {
    /// Where they were dialled. A new route is tried soon, in place of the old one.
    route: Route,
    failures: usize,
    moves: u32,
    after: Instant,
    running: Option<AbortHandle>,
}

impl Links {
    pub fn new(endpoint: Endpoint, network: MediaNetwork) -> Self {
        Self {
            endpoint,
            network,
            live: Mutex::new(HashMap::new()),
            spare: Mutex::new(HashMap::new()),
            redial: Mutex::default(),
        }
    }

    /// Dials `member_id` again soon however often that failed, at most once every [`REDIAL`].
    pub fn redial(&self, member_id: u32) {
        let mut redial = lock(&self.redial);
        redial.had.retain(|_, at| at.elapsed() < REDIAL);
        if let Entry::Vacant(had) = redial.had.entry(member_id) {
            had.insert(Instant::now());
            redial.some.insert(member_id);
        }
    }

    /// Dials everyone again soon, or as soon as the host names anyone.
    pub fn redial_everyone(&self) {
        lock(&self.redial).everyone = true;
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub fn route(&self) -> Route {
        route(&self.endpoint, self.network)
    }

    pub fn get(&self, id: EndpointId) -> Option<Connection> {
        lock(&self.live)
            .get(&id)
            .filter(|live| live.conn.close_reason().is_none() && straight(&live.conn))
            .map(|live| live.conn.clone())
    }

    pub fn connected(&self) -> HashSet<EndpointId> {
        lock(&self.live)
            .iter()
            .filter(|(_, live)| live.conn.close_reason().is_none())
            .map(|(id, _)| *id)
            .collect()
    }

    /// Drops everyone `access` no longer names, and with them whatever is still being sent.
    fn prune(&self, access: &Access) {
        for links in [&self.live, &self.spare] {
            lock(links).retain(|id, live| {
                let gone = !access.knows(*id) || !straight(&live.conn);
                if gone {
                    live.end(REVOKED);
                }
                !gone && live.conn.close_reason().is_none()
            });
        }
    }

    /// Both sides dial, since either may be the one that gets through, so two connections can
    /// open. Each side keeps the one dialled from the lower id, and so the same one.
    fn keep(&self, conn: Connection, dialled: bool, serving: AbortHandle) {
        let peer = conn.remote_id();
        let preferred = dialled == (self.endpoint.id() < peer);
        let fresh = Live {
            conn,
            dialled,
            serving,
        };
        let mut live = lock(&self.live);
        let spare = match live.remove(&peer) {
            Some(old) if old.conn.close_reason().is_none() => {
                if preferred || old.dialled == dialled {
                    live.insert(peer, fresh);
                    old
                } else {
                    live.insert(peer, old);
                    fresh
                }
            }
            _ => {
                live.insert(peer, fresh);
                return;
            }
        };
        drop(live);
        let conn = spare.conn.clone();
        if let Some(older) = lock(&self.spare).insert(peer, spare) {
            older.end(SPARED);
        }
        tokio::spawn(async move {
            tokio::time::sleep(SPARE).await;
            conn.close(SPARED.into(), b"");
        });
    }

    pub async fn close(&self) {
        for links in [&self.live, &self.spare] {
            for (_, live) in lock(links).drain() {
                live.end(REVOKED);
            }
        }
        self.endpoint.close().await;
    }
}

/// Accepts from and dials the people the host named, until the node goes.
pub(super) async fn run(node: Weak<Node>) {
    let Some((endpoint, mut changed)) = node
        .upgrade()
        .map(|node| (node.links.endpoint.clone(), node.access.watch()))
    else {
        return;
    };
    let mut handshakes = JoinSet::new();
    let mut dials: JoinSet<Option<Connection>> = JoinSet::new();
    let mut book = Book::default();
    let mut poll = tokio::time::interval(POLL);
    loop {
        tokio::select! {
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else { return };
                let direct = matches!(incoming.remote_addr(), IncomingAddr::Ip(_));
                if !direct || handshakes.len() >= HANDSHAKES {
                    incoming.refuse();
                } else {
                    handshakes.spawn(async move {
                        timeout(CONNECT, async { incoming.await.ok() }).await.ok().flatten()
                    });
                }
                continue;
            }
            Some(conn) = handshakes.join_next() => {
                let Some(node) = node.upgrade() else { return };
                if let Ok(Some(conn)) = conn {
                    open(&node, conn, false);
                }
                continue;
            }
            Some(dialled) = dials.join_next_with_id() => {
                let Some(node) = node.upgrade() else { return };
                let Ok((dial, conn)) = dialled else { continue };
                book.dialled(dial, conn.is_some());
                if let Some(conn) = conn {
                    open(&node, conn, true);
                }
                continue;
            }
            changed = changed.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            _ = poll.tick() => {}
        }
        let Some(node) = node.upgrade() else { return };
        node.links.prune(&node.access);
        let peers = node.access.peers();
        let connected = node.links.connected();
        book.follow(&peers, &connected);
        book.redial(&mut lock(&node.links.redial));
        for peer in peers {
            let id = peer.route.id;
            let Some(entry) = book.0.get_mut(&peer.member_id) else {
                continue;
            };
            if entry.running.is_some() || connected.contains(&id) || Instant::now() < entry.after {
                continue;
            }
            let addr = peer
                .route
                .dialable(node.links.network)
                .fold(EndpointAddr::new(id), EndpointAddr::with_ip_addr);
            // They may still reach us.
            if addr.is_empty() || id == endpoint.id() || dials.len() >= DIALS {
                continue;
            }
            let endpoint = endpoint.clone();
            entry.running = Some(dials.spawn(async move {
                let conn = timeout(CONNECT, endpoint.connect(addr, ALPN)).await;
                conn.ok().and_then(Result::ok)
            }));
        }
    }
}

/// Everyone being dialled or waiting for it, by member id.
#[derive(Default)]
struct Book(HashMap<u32, Dialling>);

impl Book {
    /// Matches the book to the people the host names now.
    fn follow(&mut self, peers: &[Card], connected: &HashSet<EndpointId>) {
        let named = |member_id: u32| peers.iter().any(|peer| peer.member_id == member_id);
        for peer in peers {
            let (member_id, route) = (peer.member_id, &peer.route);
            // Back in the party under another id before the last dial ended.
            let before = (self.0.iter())
                .find(|(old, entry)| entry.route.id == route.id && !named(**old))
                .map(|(old, _)| *old);
            if !self.0.contains_key(&member_id)
                && let Some(entry) = before.and_then(|old| self.0.remove(&old))
            {
                self.0.insert(member_id, entry);
            }
            let entry = (self.0.entry(member_id)).or_insert_with(|| Dialling::new(route.clone()));
            if entry.route != *route {
                entry.moved(route);
            }
            if connected.contains(&route.id) {
                entry.reached();
            }
        }
        // One still being dialled is remembered, so whoever comes and goes isn't dialled twice.
        self.0
            .retain(|member_id, entry| entry.running.is_some() || named(*member_id));
    }

    fn redial(&mut self, redial: &mut Redial) {
        let everyone = redial.everyone && !self.0.is_empty();
        redial.everyone &= !everyone;
        for (member_id, entry) in &mut self.0 {
            if everyone || redial.some.contains(member_id) {
                entry.again();
            }
        }
        redial.some.clear();
    }

    fn dialled(&mut self, dial: task::Id, through: bool) {
        let entry = self.0.values_mut().find(|entry| {
            let running = entry.running.as_ref();
            running.is_some_and(|running| running.id() == dial)
        });
        if let Some(entry) = entry {
            entry.running = None;
            if through {
                entry.reached();
            } else {
                entry.failed();
            }
        }
    }
}

impl Dialling {
    fn new(route: Route) -> Self {
        Self {
            route,
            failures: 0,
            moves: 0,
            after: Instant::now(),
            running: None,
        }
    }

    /// They can be reached elsewhere, or under another key, from now on.
    fn moved(&mut self, route: &Route) {
        let other = self.route.id != route.id;
        self.route.clone_from(route);
        let soon = self.moves < MOVES;
        if soon {
            self.moves += 1;
            self.failures = 0;
        }
        if (soon || other)
            && let Some(dial) = self.running.take()
        {
            dial.abort();
            self.failed();
        }
    }

    fn failed(&mut self) {
        self.after = Instant::now() + RETRY[self.failures.min(RETRY.len() - 1)];
        self.failures += 1;
    }

    /// Connected, whichever side dialled. If that ends, they are dialled again at once.
    fn reached(&mut self) {
        self.moves = 0;
        self.again();
    }

    fn again(&mut self) {
        self.failures = 0;
        self.after = Instant::now();
    }
}

/// Starts answering `conn`, if the host named whoever is behind it and it goes straight there.
fn open(node: &Arc<Node>, conn: Connection, dialled: bool) {
    if !node.access.knows(conn.remote_id()) || !straight(&conn) {
        conn.close(REVOKED.into(), b"");
        return;
    }
    let serving = tokio::spawn(serve(Arc::downgrade(node), conn.clone()));
    node.links.keep(conn, dialled, serving.abort_handle());
    node.linked();
}

async fn serve(node: Weak<Node>, conn: Connection) {
    // Dropped with this task, which ends every answer still being written.
    let mut answers = JoinSet::new();
    loop {
        tokio::select! {
            stream = conn.accept_bi() => {
                let Ok((send, recv)) = stream else { return };
                if !straight(&conn) {
                    conn.close(REVOKED.into(), b"");
                    return;
                }
                let Some(node) = node.upgrade() else { return };
                let peer = conn.remote_id();
                answers.spawn(async move { node.answer(peer, send, recv).await });
            }
            Some(_) = answers.join_next() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_friends_elsewhere_need_is_told_from_those_only_a_home_knows() {
        for home in [
            "192.168.1.4:9000",
            "10.0.0.4:9000",
            "172.20.0.1:9000",
            "100.64.3.4:9000",
            "[::ffff:192.168.1.4]:9000",
            "[fd12::4]:9000",
        ] {
            assert!(!public(home.parse().unwrap()), "{home}");
        }
        for elsewhere in [
            "93.184.216.34:9000",
            "100.128.0.1:9000",
            "[2001:db8::4]:9000",
        ] {
            assert!(public(elsewhere.parse().unwrap()), "{elsewhere}");
        }
    }

    #[test]
    fn neither_public_nor_home_addresses_crowd_the_other_out() {
        let addrs = |kind: &str| -> Vec<SocketAddr> {
            (1..=8)
                .map(|n| kind.replace('#', &n.to_string()).parse().unwrap())
                .collect()
        };
        let (home, elsewhere) = (addrs("192.168.#.4:9000"), addrs("[2001:db8::#]:9000"));
        for (many, one) in [(&home, elsewhere[0]), (&elsewhere, home[0])] {
            let told = spread(many.iter().copied().chain([one]).collect());
            assert_eq!(told.len(), MAX_ADDRS);
            assert!(told.contains(&one), "{told:?}");
        }
    }

    fn card(member_id: u32) -> Card {
        Card {
            member_id,
            route: Route {
                id: iroh::SecretKey::generate().public(),
                addrs: vec!["192.168.1.4:9000".parse().unwrap()],
            },
            helps: false,
        }
    }

    fn wait(book: &Book, member_id: u32) -> Duration {
        book.0[&member_id].after - Instant::now()
    }

    /// Fails to reach `member_id` as often as it takes to be left alone for longest.
    fn give_up_on(book: &mut Book, member_id: u32) {
        for _ in 0..RETRY.len() {
            book.0.get_mut(&member_id).unwrap().failed();
        }
        assert_eq!(wait(book, member_id), RETRY[RETRY.len() - 1]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_key_every_time_does_not_make_someone_new_to_dial() {
        let mut book = Book::default();
        let nobody = HashSet::new();
        for _ in 0..=MOVES {
            book.follow(&[card(4)], &nobody);
        }
        give_up_on(&mut book, 4);
        for _ in 0..20 {
            book.follow(&[card(4)], &nobody);
        }
        assert_eq!(book.0.len(), 1);
        assert_eq!(wait(&book, 4), RETRY[RETRY.len() - 1]);
        book.0.get_mut(&4).unwrap().failed();
        assert_eq!(wait(&book, 4), RETRY[RETRY.len() - 1]);
    }

    #[tokio::test(start_paused = true)]
    async fn asking_again_or_coming_in_starts_the_dials_over() {
        let mut book = Book::default();
        let peers = [card(4), card(5)];
        let nobody = HashSet::new();
        book.follow(&peers, &nobody);
        for member_id in [4, 5] {
            give_up_on(&mut book, member_id);
        }
        let mut redial = Redial::default();
        redial.some.insert(4);
        book.redial(&mut redial);
        assert_eq!(wait(&book, 4), Duration::ZERO);
        assert_eq!(wait(&book, 5), RETRY[RETRY.len() - 1]);

        // They got through to us, so a dial after that is the first again.
        book.follow(&peers, &HashSet::from([peers[1].route.id]));
        book.0.get_mut(&5).unwrap().failed();
        assert_eq!(wait(&book, 5), RETRY[0]);

        // Back in the party, before the host has named anyone.
        let mut redial = Redial {
            everyone: true,
            ..Redial::default()
        };
        book.follow(&[], &nobody);
        book.redial(&mut redial);
        book.follow(&peers, &nobody);
        give_up_on(&mut book, 4);
        book.redial(&mut redial);
        assert_eq!(wait(&book, 4), Duration::ZERO);
        assert!(!redial.everyone);
    }

    #[tokio::test]
    async fn one_person_asking_all_the_time_is_dialled_anew_only_now_and_then() {
        let endpoint = bind(MediaNetwork::Loopback).await.unwrap();
        let links = Links::new(endpoint, MediaNetwork::Loopback);
        let asked = || std::mem::take(&mut lock(&links.redial).some);
        links.redial(4);
        assert_eq!(asked(), HashSet::from([4]));
        links.redial(4);
        links.redial(5);
        assert_eq!(asked(), HashSet::from([5]));
        tokio::time::pause();
        tokio::time::advance(REDIAL).await;
        links.redial(4);
        assert_eq!(asked(), HashSet::from([4]));
    }

    /// Two media endpoints on the real internet settings, one told the other's relay: the
    /// connection that comes in through it is refused.
    #[tokio::test]
    #[ignore = "uses the internet"]
    async fn a_connection_through_a_relay_is_not_straight() {
        let host = bind(MediaNetwork::Direct).await.unwrap();
        let guest = Endpoint::builder(presets::N0)
            .clear_ip_transports()
            .bind()
            .await
            .unwrap();
        host.online().await;
        let relay = host.addr().relay_urls().next().unwrap().clone();
        let addr = EndpointAddr::new(host.id()).with_relay_url(relay);
        let (accepted, dialled) = tokio::join!(
            async {
                let incoming = host.accept().await.unwrap();
                assert!(!matches!(incoming.remote_addr(), IncomingAddr::Ip(_)));
                incoming.await.unwrap()
            },
            guest.connect(addr, ALPN)
        );
        assert!(!straight(&accepted));
        dialled.unwrap().close(0u32.into(), b"");
        assert!(
            route(&host, MediaNetwork::Direct)
                .addrs
                .iter()
                .any(|addr| public(*addr))
        );
    }
}
