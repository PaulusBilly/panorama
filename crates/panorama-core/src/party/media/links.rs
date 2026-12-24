//! Direct connections to the people the host named, kept open for as long as it names them.
use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    sync::{Mutex, Weak},
    time::Duration,
};

use iroh::{
    Endpoint, EndpointAddr, EndpointId,
    endpoint::{Connection, PortmapperConfig, QuicTransportConfig, presets},
};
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

/// An endpoint that has no relay and asks no lookup service, so what it carries can only go
/// straight from one machine to the other.
pub(super) async fn bind(network: MediaNetwork) -> Option<Endpoint> {
    let transport = QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(STREAMS.into())
        .max_concurrent_uni_streams(0u32.into())
        .max_idle_timeout(IDLE.try_into().ok())
        .build();
    let builder = Endpoint::builder(presets::Minimal)
        .clear_relay_transports()
        .clear_address_lookup()
        .transport_config(transport)
        .alpns(vec![ALPN.to_vec()]);
    let builder = match network {
        MediaNetwork::Direct => builder,
        MediaNetwork::Loopback => builder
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
    addrs.truncate(MAX_ADDRS);
    Route {
        id: endpoint.id(),
        addrs,
    }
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
    failures: usize,
    after: Instant,
    running: bool,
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
            .filter(|live| live.conn.close_reason().is_none())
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
                let gone = !access.knows(*id);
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
                if handshakes.len() >= HANDSHAKES {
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
                entry.running = false;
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
        book.retain(|id, entry| entry.running || peers.iter().any(|peer| peer.route.id == *id));
        let connected = node.links.connected();
        for peer in peers {
            let id = peer.route.id;
            let entry = book.entry(id).or_insert_with(Dialling::new);
            if entry.running || connected.contains(&id) || Instant::now() < entry.after {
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
            entry.running = true;
            let endpoint = endpoint.clone();
            dials.spawn(async move {
                let conn = timeout(CONNECT, endpoint.connect(addr, ALPN)).await;
                (id, conn.ok().and_then(Result::ok))
            });
        }
    }
}

impl Dialling {
    fn new() -> Self {
        Self {
            failures: 0,
            after: Instant::now(),
            running: false,
        }
    }
}

/// Starts answering `conn`, if the host named whoever is behind it.
fn open(node: &std::sync::Arc<Node>, conn: Connection, dialled: bool) {
    if !node.access.knows(conn.remote_id()) {
        conn.close(REVOKED.into(), b"");
        return;
    }
    let serving = tokio::spawn(serve(std::sync::Arc::downgrade(node), conn.clone()));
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
                let Some(node) = node.upgrade() else { return };
                let peer = conn.remote_id();
                answers.spawn(async move { node.answer(peer, send, recv).await });
            }
            Some(_) = answers.join_next() => {}
        }
    }
}
