//! Direct connections to the people the host named, kept open for as long as it names them.
use std::{
    collections::{HashMap, HashSet},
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
    task::{AbortHandle, JoinSet},
    time::{Instant, timeout},
};

use super::{
    access::Access,
    node::Node,
    wire::{MAX_ADDRS, Route, usable},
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
const SPARE: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(500);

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
/// reach each other without it. Nobody is told its relay, it looks nobody up, and [`straight`]
/// refuses a connection that would go through one.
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

/// When to dial someone again.
struct Dialling {
    /// Where they were dialled. A new list is tried soon, in place of the old one.
    addrs: Vec<SocketAddr>,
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
        }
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
    let mut dials: JoinSet<(EndpointId, Option<Connection>)> = JoinSet::new();
    let mut book: HashMap<EndpointId, Dialling> = HashMap::new();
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
            Some(dialled) = dials.join_next() => {
                let Some(node) = node.upgrade() else { return };
                let Ok((peer, conn)) = dialled else { continue };
                let entry = book.entry(peer).or_insert_with(Dialling::new);
                entry.running = None;
                match conn {
                    Some(conn) => {
                        entry.failures = 0;
                        open(&node, conn, true);
                    }
                    None => {
                        entry.after = Instant::now() + RETRY[entry.failures.min(RETRY.len() - 1)];
                        entry.failures += 1;
                    }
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
        // One still being dialled is remembered, so whoever comes and goes isn't dialled twice.
        book.retain(|id, entry| {
            entry.running.is_some() || peers.iter().any(|peer| peer.route.id == *id)
        });
        let connected = node.links.connected();
        for peer in peers {
            let id = peer.route.id;
            let entry = book.entry(id).or_insert_with(Dialling::new);
            if entry.addrs != peer.route.addrs {
                entry.addrs.clone_from(&peer.route.addrs);
                if entry.moves < MOVES {
                    entry.moves += 1;
                    entry.failures = 0;
                    if let Some(dial) = entry.running.take() {
                        dial.abort();
                        entry.after = Instant::now() + RETRY[0];
                    }
                }
            }
            if connected.contains(&id) {
                entry.moves = 0;
            }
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
                (id, conn.ok().and_then(Result::ok))
            }));
        }
    }
}

impl Dialling {
    fn new() -> Self {
        Self {
            addrs: Vec::new(),
            failures: 0,
            moves: 0,
            after: Instant::now(),
            running: None,
        }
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
