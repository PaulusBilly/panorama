//! The two ends of sharing a file, for whoever runs the party's connections: feed them what the
//! party's people say about media, and send what they answer.
use std::{
    fmt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};

use tokio::{
    sync::{Semaphore, mpsc::UnboundedSender},
    time::Instant,
};

use super::{
    PartyFetch, Transfers, Uploads, Viewer,
    access::{Access, RENEW},
    chunks,
    directory::{Directory, Permissions},
    file::SharedFile,
    links::{self, Links, MediaNetwork},
    node::{Node, Origin},
    wire::{DIGESTS, Generation, MediaDown, MediaUp, SharedInfo},
};
use crate::{media::lock, party::ConnId};

/// How often new connections and addresses are told to the others.
const NEWS: Duration = Duration::from_millis(500);
/// Digest requests answered at once. More wait for the guest to ask again.
const DIGEST_TASKS: usize = 4;

/// This machine could not open a media connection at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaSetupError;

impl fmt::Display for MediaSetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Could not open the direct media connection")
    }
}

impl std::error::Error for MediaSetupError {}

/// The host's side: reads the file and decides who may have it.
pub struct HostMedia {
    node: Arc<Node>,
    book: Arc<Book>,
    digesting: Arc<Semaphore>,
}

struct Book {
    directory: Mutex<Directory>,
    out: UnboundedSender<(ConnId, MediaDown)>,
}

impl Book {
    /// Changes the directory and lets the new list take effect here before anyone hears of it.
    fn update(&self, node: &Node, change: impl FnOnce(&mut Directory) -> Vec<(ConnId, MediaDown)>) {
        let mut directory = lock(&self.directory);
        let sends = change(&mut directory);
        node.access.set_peers(directory.guests());
        for send in sends {
            let _ = self.out.send(send);
        }
    }
}

impl HostMedia {
    /// `out` carries what to send each guest on the party's connection. `permissions` are the
    /// party's, the same for every file it shares.
    pub async fn start(
        file: SharedFile,
        network: MediaNetwork,
        permissions: Permissions,
        out: UnboundedSender<(ConnId, MediaDown)>,
    ) -> Result<Self, MediaSetupError> {
        let endpoint = links::bind(network).await.ok_or(MediaSetupError)?;
        Self::on(Links::new(endpoint, network), file, permissions, out)
    }

    pub(super) fn on(
        links: Links,
        file: SharedFile,
        permissions: Permissions,
        out: UnboundedSender<(ConnId, MediaDown)>,
    ) -> Result<Self, MediaSetupError> {
        let generation = Generation::new().ok_or(MediaSetupError)?;
        let directory = Mutex::new(Directory::new(generation, links.route(), permissions));
        let size = file.size();
        let node = Node::start(generation, size, Origin::File(file), Access::host(), links);
        let book = Arc::new(Book { directory, out });
        let news = tokio::spawn({
            let (node, book) = (Arc::downgrade(&node), book.clone());
            async move {
                let mut tick = tokio::time::interval(NEWS);
                loop {
                    tick.tick().await;
                    let Some(node) = node.upgrade() else { return };
                    let connected = node.links.connected();
                    let route = node.links.route();
                    book.update(&node, |directory| {
                        let mut sends = directory.set_host_route(route);
                        sends.extend(directory.reached(&connected));
                        sends
                    });
                }
            }
        });
        node.own(news.abort_handle());
        Ok(Self {
            node,
            book,
            digesting: Arc::new(Semaphore::new(DIGEST_TASKS)),
        })
    }

    /// What tells guests about the file, inside [`crate::party::PartyMedia`].
    pub fn info(&self) -> SharedInfo {
        SharedInfo {
            generation: self.node.generation,
            size: self.node.size,
        }
    }

    /// The file for the host's own player.
    pub fn fetch(&self) -> PartyFetch {
        PartyFetch::new(self.node.clone())
    }

    /// Someone the party let in. `who` is the key their party connection proves.
    pub fn joined(&self, conn: ConnId, member_id: u32, who: String) {
        lock(&self.book.directory).joined(conn, member_id, who);
    }

    /// Their party connection ended, and with it their claim to the file.
    pub fn left(&self, conn: ConnId) {
        self.book
            .update(&self.node, |directory| directory.left(conn));
    }

    /// Lets one person stream the file, or stops them for the rest of the party.
    pub fn allow(&self, member_id: u32, allowed: bool) {
        self.book
            .update(&self.node, |directory| directory.allow(member_id, allowed));
    }

    /// The most the host sends, in bytes a second.
    pub fn set_limit(&self, bytes_a_second: Option<u64>) {
        self.node.set_limit(bytes_a_second);
    }

    pub fn viewers(&self) -> Vec<Viewer> {
        lock(&self.book.directory).viewers()
    }

    pub fn transfers(&self) -> Transfers {
        self.node.transfers()
    }

    pub fn message(&self, conn: ConnId, msg: &MediaUp) {
        let streams = |generation| lock(&self.book.directory).streams(conn, generation);
        match *msg {
            MediaUp::Renew { generation, nonce } if streams(generation) => {
                let lease = MediaDown::Lease { generation, nonce };
                let _ = self.book.out.send((conn, lease));
            }
            MediaUp::Digests { generation, first } if streams(generation) => {
                let Ok(permit) = self.digesting.clone().try_acquire_owned() else {
                    return;
                };
                let (node, book) = (self.node.clone(), self.book.clone());
                tokio::spawn(async move {
                    let _permit = permit;
                    let mut digests = Vec::new();
                    for index in first..(first + DIGESTS).min(chunks(node.size)) {
                        let Some(digest) = node.digest(index).await else {
                            break;
                        };
                        digests.push(digest);
                    }
                    let _ = book.out.send((
                        conn,
                        MediaDown::Digests {
                            generation,
                            first,
                            digests,
                        },
                    ));
                });
            }
            MediaUp::Renew { .. } | MediaUp::Digests { .. } => {}
            MediaUp::Accept { .. } | MediaUp::Leave { .. } => {
                self.book
                    .update(&self.node, |directory| directory.message(conn, msg));
            }
        }
    }

    /// Stops sharing: every transfer ends now.
    pub async fn close(&self) {
        self.node.close().await;
    }
}

impl Drop for HostMedia {
    fn drop(&mut self) {
        close_later(&self.node);
    }
}

/// A guest's side: streams the file, and passes chunks on if this person agreed to.
pub struct GuestMedia {
    node: Arc<Node>,
    shared: Arc<GuestShared>,
}

struct GuestShared {
    uploads: Mutex<Uploads>,
    up: UnboundedSender<MediaUp>,
    /// The host stopped streaming to this guest.
    revoked: AtomicBool,
    /// The party's connection is up, so the host may hear this guest.
    joined: AtomicBool,
}

impl GuestShared {
    fn accept(&self, node: &Node) {
        let _ = self.up.send(MediaUp::Accept {
            generation: node.generation,
            route: node.links.route(),
            helps: lock(&self.uploads).helps,
        });
    }

    fn live(&self) -> bool {
        self.joined.load(Ordering::Relaxed) && !self.revoked.load(Ordering::Relaxed)
    }
}

impl GuestMedia {
    /// Agrees to stream what `info` describes, which tells the host and its helpers this
    /// machine's address. `up` carries what to send the host on the party's connection.
    pub async fn start(
        info: SharedInfo,
        me: u32,
        uploads: Uploads,
        network: MediaNetwork,
        up: UnboundedSender<MediaUp>,
    ) -> Result<Self, MediaSetupError> {
        let endpoint = links::bind(network).await.ok_or(MediaSetupError)?;
        let node = Node::start(
            info.generation,
            info.size,
            Origin::Host {
                up: up.clone(),
                me: AtomicU32::new(me),
            },
            Access::guest(uploads.helps),
            Links::new(endpoint, network),
        );
        node.set_limit(uploads.limit);
        let shared = Arc::new(GuestShared {
            uploads: Mutex::new(uploads),
            up,
            revoked: AtomicBool::new(false),
            joined: AtomicBool::new(true),
        });
        shared.accept(&node);
        let upkeep = tokio::spawn({
            let (node, shared) = (Arc::downgrade(&node), shared.clone());
            async move {
                let mut news = tokio::time::interval(NEWS);
                let mut told = None;
                let mut renewed: Option<Instant> = None;
                loop {
                    news.tick().await;
                    let Some(node) = node.upgrade() else { return };
                    if !shared.live() {
                        renewed = None;
                        continue;
                    }
                    let route = node.links.route();
                    if told
                        .replace(route.clone())
                        .is_some_and(|told| told != route)
                    {
                        shared.accept(&node);
                    }
                    let now = Instant::now();
                    if renewed.is_none_or(|at| now - at >= RENEW)
                        && let Some(nonce) = node.access.renew(now)
                    {
                        renewed = Some(now);
                        let generation = node.generation;
                        let _ = shared.up.send(MediaUp::Renew { generation, nonce });
                    }
                }
            }
        });
        node.own(upkeep.abort_handle());
        Ok(Self { node, shared })
    }

    /// The file for this guest's player.
    pub fn fetch(&self) -> PartyFetch {
        PartyFetch::new(self.node.clone())
    }

    pub fn message(&self, msg: MediaDown) {
        let node = &self.node;
        match msg {
            MediaDown::Peers { generation, peers } if generation == node.generation => {
                self.shared.revoked.store(false, Ordering::Relaxed);
                node.access.set_peers(peers);
            }
            MediaDown::Lease { generation, nonce } if generation == node.generation => {
                node.access.renewed(nonce);
            }
            MediaDown::Digests {
                generation,
                first,
                digests,
            } if generation == node.generation => node.digested(first, digests),
            MediaDown::Revoked { generation } if generation == node.generation => {
                self.shared.revoked.store(true, Ordering::Relaxed);
                node.access.revoke();
            }
            _ => {}
        }
    }

    /// Changes whether, and how fast, this guest passes chunks on. Turning it off stops what is
    /// being sent.
    pub fn set_uploads(&self, uploads: Uploads) {
        *lock(&self.shared.uploads) = uploads;
        self.node.access.set_sends(uploads.helps);
        self.node.set_limit(uploads.limit);
        if self.shared.live() {
            self.shared.accept(&self.node);
        }
    }

    /// How much the player has loaded ahead of the picture.
    pub fn set_loaded(&self, loaded: Duration) {
        self.node.set_loaded(loaded);
    }

    /// The party's connection dropped. Nothing more is passed on until the host grants it again.
    pub fn dropped(&self) {
        self.shared.joined.store(false, Ordering::Relaxed);
        self.node.access.revoke();
    }

    /// Back in the party, perhaps under another member id: asks the host again.
    pub fn rejoined(&self, me: u32) {
        self.node.set_me(me);
        self.shared.joined.store(true, Ordering::Relaxed);
        self.shared.accept(&self.node);
    }

    /// Whether the host stopped streaming to this guest.
    pub fn revoked(&self) -> bool {
        self.shared.revoked.load(Ordering::Relaxed)
    }

    /// Whether anyone who has the film can be reached right now.
    pub fn reachable(&self) -> bool {
        !self.node.links.connected().is_empty()
    }

    pub fn transfers(&self) -> Transfers {
        self.node.transfers()
    }

    pub async fn close(&self) {
        if self.shared.live() {
            let generation = self.node.generation;
            let _ = self.shared.up.send(MediaUp::Leave { generation });
        }
        self.node.close().await;
    }
}

impl Drop for GuestMedia {
    fn drop(&mut self) {
        close_later(&self.node);
    }
}

/// The last owner may be the interface, which runs outside the runtime.
fn close_later(node: &Arc<Node>) {
    let closing = node.clone();
    node.runtime.spawn(async move { closing.close().await });
}

#[cfg(test)]
impl GuestMedia {
    pub(super) async fn chunk(&self, index: u64) -> Result<bytes::Bytes, crate::media::MediaError> {
        self.node.chunk(index).await
    }

    /// Holds these bytes as if they were the chunk.
    pub(super) fn poison(&self, index: u64, bytes: bytes::Bytes) {
        self.node.poison(index, bytes);
    }

    pub(super) fn node_links(&self) -> usize {
        self.node.links.connected().len()
    }

    pub(super) fn node(&self) -> Arc<Node> {
        self.node.clone()
    }

    pub(super) fn node_leased(&self) -> bool {
        self.node
            .access
            .peers()
            .iter()
            .any(|peer| self.node.access.may_send(peer.route.id, Instant::now()))
    }
}
