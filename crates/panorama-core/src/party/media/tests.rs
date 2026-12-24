use std::{
    collections::BTreeMap,
    io::Write,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use bytes::Bytes;
use futures::StreamExt;
use http::{HeaderMap, Method, header};
use iroh::{
    EndpointId, SecretKey,
    endpoint::{Controller, ControllerFactory, ControllerMetrics},
};
use tokio::{
    sync::mpsc::{self, UnboundedReceiver},
    time::{Instant, sleep, timeout},
};

use super::{
    access::{Access, LEASE},
    directory::{Directory, owner},
    links::{self, Links},
    wire::{Answer, Ask, MAX_ADDRS, usable},
    *,
};
use crate::{
    media::{
        MediaError,
        cache::MediaCacheOptions,
        fetch::{FetchRequest, MediaFetch},
        lock,
        proxy::ProxyOptions,
    },
    party::{ConnId, Down, Up, decode_down, decode_up, encode},
};

const SOON: Duration = Duration::from_secs(20);

fn film(chunks: u64) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let len = (chunks * CHUNK - 12_345) as usize;
    let mut bytes = Vec::with_capacity(len + 8);
    while bytes.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        bytes.extend_from_slice(&state.to_le_bytes());
    }
    bytes.truncate(len);
    bytes
}

fn saved(bytes: &[u8]) -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(bytes).unwrap();
    file.flush().unwrap();
    file
}

struct Guest {
    media: Arc<GuestMedia>,
    /// The party's connection carries messages both ways while this holds.
    heard: Arc<Mutex<bool>>,
}

/// A host and its guests on this machine, with the party's connections as channels.
struct Party {
    film: Vec<u8>,
    file: tempfile::NamedTempFile,
    host: Arc<HostMedia>,
    guests: BTreeMap<u32, Guest>,
    inboxes: Arc<Mutex<BTreeMap<u32, Arc<GuestMedia>>>>,
    cut: Arc<Mutex<BTreeMap<u32, Arc<Mutex<bool>>>>>,
}

impl Party {
    async fn new(chunks: u64) -> Self {
        let endpoint = links::bind(MediaNetwork::Loopback).await.unwrap();
        Self::on(Links::new(endpoint, MediaNetwork::Loopback), chunks)
    }

    fn on(links: Links, chunks: u64) -> Self {
        let film = film(chunks);
        let file = saved(&film);
        let shared = SharedFile::open(file.path()).unwrap();
        let (out, mut sends): (_, UnboundedReceiver<(ConnId, MediaDown)>) =
            mpsc::unbounded_channel();
        let host = HostMedia::on(links, shared, Permissions::default(), out).unwrap();
        let inboxes: Arc<Mutex<BTreeMap<u32, Arc<GuestMedia>>>> = Arc::default();
        let cut: Arc<Mutex<BTreeMap<u32, Arc<Mutex<bool>>>>> = Arc::default();
        tokio::spawn({
            let (inboxes, cut) = (inboxes.clone(), cut.clone());
            async move {
                while let Some((conn, msg)) = sends.recv().await {
                    let line = encode(&Down::Media { msg });
                    let Ok(Down::Media { msg }) = decode_down(&line) else {
                        panic!("{line}");
                    };
                    // A guest is asked in before its media is ready to hear the answer.
                    for _ in 0..100 {
                        if lock(&inboxes).contains_key(&conn.0) {
                            break;
                        }
                        sleep(Duration::from_millis(5)).await;
                    }
                    let heard = lock(&cut).get(&conn.0).is_none_or(|heard| *lock(heard));
                    let guest = lock(&inboxes).get(&conn.0).cloned();
                    if let Some(guest) = guest.filter(|_| heard) {
                        guest.message(msg);
                    }
                }
            }
        });
        Self {
            film,
            file,
            host: Arc::new(host),
            guests: BTreeMap::new(),
            inboxes,
            cut,
        }
    }

    async fn join(&mut self, id: u32, uploads: Uploads) -> Arc<GuestMedia> {
        self.host.joined(ConnId(id), id, format!("key {id}"));
        let (up, mut asks) = mpsc::unbounded_channel();
        let heard = Arc::new(Mutex::new(true));
        lock(&self.cut).insert(id, heard.clone());
        tokio::spawn({
            let (host, heard) = (self.host.clone(), heard.clone());
            async move {
                while let Some(msg) = asks.recv().await {
                    let line = encode(&Up::Media { msg });
                    let Ok(Up::Media { msg }) = decode_up(&line) else {
                        panic!("{line}");
                    };
                    if *lock(&heard) {
                        host.message(ConnId(id), &msg);
                    }
                }
            }
        });
        let media = GuestMedia::start(self.host.info(), id, uploads, MediaNetwork::Loopback, up)
            .await
            .unwrap();
        let media = Arc::new(media);
        lock(&self.inboxes).insert(id, media.clone());
        self.guests.insert(
            id,
            Guest {
                media: media.clone(),
                heard,
            },
        );
        media
    }

    async fn of(chunks: u64, helpers: u32) -> Self {
        let mut party = Self::new(chunks).await;
        for id in 1..=helpers {
            party.join(id, HELPS).await;
        }
        party.settled().await;
        party
    }

    /// Until every guest who helps is known to do so.
    async fn settled(&self) {
        let ready = async {
            loop {
                let viewers = self.host.viewers();
                let helping = viewers.iter().filter(|viewer| viewer.helps).count();
                let linked = |guest: &Guest| {
                    guest.media.node_links() == viewers.len() && guest.media.node_leased()
                };
                if helping == viewers.len() && self.guests.values().all(linked) {
                    return;
                }
                sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(SOON, ready).await.expect("the party links up");
    }

    /// The chunks guest `id` gets from the host for the others.
    fn owned_by(&self, id: u32) -> Vec<u64> {
        let of = |guest: &Guest| guest.media.node().links.endpoint().id();
        let everyone = self.guests.values().map(of).collect::<Vec<_>>();
        let (generation, id) = (self.host.info().generation, of(&self.guests[&id]));
        (0..chunks(self.film.len() as u64))
            .filter(|index| owner(generation, *index, everyone.iter().copied()) == Some(id))
            .collect()
    }

    fn chunk(&self, index: u64) -> &[u8] {
        let from = (index * CHUNK) as usize;
        &self.film[from..self.film.len().min(from + CHUNK as usize)]
    }
}

/// A host's upload of so many bytes a second.
#[derive(Clone, Debug)]
struct Upload(u64);

impl ControllerFactory for Upload {
    fn build(self: Arc<Self>, _: std::time::Instant, _: u16) -> Box<dyn Controller> {
        self.clone_box()
    }
}

impl Controller for Upload {
    fn on_congestion_event(
        &mut self,
        _: std::time::Instant,
        _: std::time::Instant,
        _: bool,
        _: bool,
        _: u64,
        _: u64,
    ) {
    }

    fn on_mtu_update(&mut self, _: u16) {}

    fn window(&self) -> u64 {
        1 << 20
    }

    fn metrics(&self) -> ControllerMetrics {
        let mut metrics = ControllerMetrics::default();
        metrics.congestion_window = self.window();
        metrics.pacing_rate = Some(self.0);
        metrics.send_quantum = Some(16 * 1024);
        metrics
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(self.clone())
    }

    fn initial_window(&self) -> u64 {
        self.window()
    }

    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

const HELPS: Uploads = Uploads {
    helps: true,
    limit: None,
};
const WATCHES: Uploads = Uploads {
    helps: false,
    limit: None,
};

async fn read(media: &GuestMedia, range: &str) -> Result<(u16, HeaderMap, Vec<u8>), MediaError> {
    let fetch = media.fetch();
    let mut headers = HeaderMap::new();
    headers.insert(header::RANGE, range.parse().unwrap());
    let request = FetchRequest {
        method: Method::GET,
        headers,
    };
    let response = fetch.fetch(fetch.source(), request).await?;
    let mut body = Vec::new();
    let mut parts = response.body;
    while let Some(part) = parts.next().await {
        body.extend_from_slice(&part?);
    }
    Ok((response.status, response.headers, body))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn everyone_gets_the_exact_file_and_the_host_sends_it_about_once() {
    let party = Party::of(12, 4).await;
    for index in 0..12 {
        let everyone = party.guests.values().map(|guest| {
            let guest = guest.media.clone();
            async move { guest.chunk(index).await.unwrap() }
        });
        for bytes in futures::future::join_all(everyone).await {
            assert!(bytes == party.chunk(index), "chunk {index}");
        }
    }
    let film = party.film.len() as u64;
    let sent = party.host.transfers().sent;
    assert!(sent >= film);
    assert!(
        sent <= film * 2,
        "{:.1} copies for four guests",
        sent as f64 / film as f64
    );
    for guest in party.guests.values() {
        assert_eq!(guest.media.transfers().rejected, 0);
    }
}

/// Sharing the upload, chunks loaded ahead would hold up the one the player is about to need. Nor
/// may they overtake one further on, such as the film's index.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_a_slow_upload_the_chunk_asked_for_first_does_not_wait_for_the_others() {
    let upload = Arc::new(Upload(2 * CHUNK));
    let endpoint = links::bind_paced(MediaNetwork::Loopback, upload)
        .await
        .unwrap();
    let mut party = Party::on(Links::new(endpoint, MediaNetwork::Loopback), 4);
    let guest = party.join(1, WATCHES).await;
    timeout(SOON, async {
        while guest.node_links() == 0 {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the party links up");
    let asked = Instant::now();
    let order = [3, 0, 1, 2];
    let arrivals = futures::future::join_all((0..).zip(order).map(|(place, index)| {
        let guest = guest.clone();
        async move {
            sleep(Duration::from_millis(50) * place).await;
            guest.chunk(index).await.unwrap();
            asked.elapsed()
        }
    }))
    .await;
    assert!(arrivals.is_sorted(), "{arrivals:?}");
    assert!(arrivals[0] < arrivals[3] / 2, "{arrivals:?}");
}

/// Three megabits a second, four chunks at once: the last one comes after 22 seconds, and with
/// two friends loading after 45.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "takes a minute"]
async fn on_a_very_slow_upload_every_chunk_comes_and_is_sent_once() {
    let upload = Arc::new(Upload(CHUNK / 11));
    let endpoint = links::bind_paced(MediaNetwork::Loopback, upload)
        .await
        .unwrap();
    let mut party = Party::on(Links::new(endpoint, MediaNetwork::Loopback), 4);
    let guest = party.join(1, WATCHES).await;
    timeout(SOON, async {
        while guest.node_links() == 0 {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the party links up");
    let asked = Instant::now();
    let chunks = futures::future::join_all((0..4).map(|index| guest.chunk(index))).await;
    assert!(asked.elapsed() > Duration::from_secs(35), "slow enough");
    assert!(
        (0..)
            .zip(chunks)
            .all(|(index, chunk)| chunk.unwrap() == party.chunk(index))
    );
    assert_eq!(party.host.transfers().sent, party.film.len() as u64);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn any_range_reads_like_the_file() {
    let party = Party::of(3, 1).await;
    let guest = &party.guests[&1].media;
    let size = party.film.len();
    let edge = CHUNK as usize;
    for (from, to) in [
        (0, 1),
        (edge - 1, edge + 1),
        (edge * 2, size),
        (size - 1, size),
        (5, edge * 2 + 5),
    ] {
        let (status, headers, body) = read(guest, &format!("bytes={from}-{}", to - 1))
            .await
            .unwrap();
        assert_eq!(status, 206);
        assert!(body == party.film[from..to], "{from}..{to}");
        assert_eq!(
            headers[header::CONTENT_RANGE],
            format!("bytes {from}-{}/{size}", to - 1)
        );
    }
    let (_, _, past) = read(guest, &format!("bytes={}-{}", size - 3, size + 90))
        .await
        .unwrap();
    assert!(past == party.film[size - 3..]);
    let (_, _, tail) = read(guest, "bytes=-7").await.unwrap();
    assert!(tail == party.film[size - 7..]);
    for bad in [
        format!("bytes={size}-"),
        "bytes=9-3".into(),
        "lines=1-2".into(),
    ] {
        assert_eq!(
            read(guest, &bad).await.err(),
            Some(MediaError::Status(416)),
            "{bad}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_players_proxy_serves_the_shared_file() {
    let party = Party::of(4, 1).await;
    let fetch = party.guests[&1].media.fetch();
    let cache = tempfile::tempdir().unwrap();
    let options = ProxyOptions {
        cache: MediaCacheOptions {
            directory: cache.path().to_owned(),
            ..ProxyOptions::default().cache
        },
        ..ProxyOptions::default()
    };
    let mut proxy = fetch.proxy(options).await.unwrap();
    let session = proxy.create_session(fetch.source()).await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let from = party.film.len() - 3_000_000;
    let response = client
        .get(&session.url)
        .header("range", format!("bytes={from}-"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 206);
    assert!(response.bytes().await.unwrap() == party.film[from..]);
    session.close().await;
    proxy.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_helper_that_sends_wrong_bytes_is_caught_and_never_asked_again() {
    let party = Party::of(16, 2).await;
    let liar = &party.guests[&2].media;
    let theirs = party.owned_by(2);
    for index in &theirs {
        liar.poison(*index, Bytes::from(vec![7; party.chunk(*index).len()]));
    }
    let guest = &party.guests[&1].media;
    for index in theirs {
        assert!(guest.chunk(index).await.unwrap() == party.chunk(index));
    }
    assert_eq!(guest.transfers().rejected, 1);
    assert_eq!(guest.transfers().from_helpers, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_helper_leaving_midway_stops_nobody() {
    let mut party = Party::of(12, 3).await;
    let leaver = party.guests.remove(&3).unwrap();
    let guests = party.guests.values().map(|guest| {
        let guest = guest.media.clone();
        async move {
            let mut film = Vec::new();
            for index in 0..12 {
                film.extend_from_slice(&guest.chunk(index).await.unwrap());
            }
            film
        }
    });
    let leaving = async {
        sleep(Duration::from_millis(60)).await;
        leaver.media.close().await;
    };
    let (films, ()) = tokio::join!(futures::future::join_all(guests), leaving);
    assert!(films.iter().all(|film| *film == party.film));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn someone_the_host_stops_gets_nothing_more_from_anyone() {
    let party = Party::of(8, 3).await;
    let stopped = &party.guests[&2].media;
    stopped.chunk(0).await.unwrap();
    party.host.allow(2, false);
    let gone = async {
        while stopped.reachable() || !stopped.revoked() {
            sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(2), gone).await.unwrap();
    let late = timeout(Duration::from_secs(1), stopped.chunk(5)).await;
    assert!(!matches!(late, Ok(Ok(_))));
    assert!(party.guests[&1].media.chunk(5).await.is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_helper_cut_off_from_the_host_stops_sending_by_itself() {
    let party = Party::of(8, 2).await;
    let helper = &party.guests[&2];
    let other = &party.guests[&1].media;
    // The helper has every chunk and a working connection to its friend. Only its line to the
    // host's authority is gone.
    for index in 0..8 {
        helper.media.chunk(index).await.unwrap();
    }
    *lock(&helper.heard) = false;
    let before = helper.media.transfers().sent;
    other.chunk(1).await.unwrap();
    sleep(LEASE + Duration::from_millis(500)).await;
    let lapsed = helper.media.transfers().sent;
    for index in 2..8 {
        assert!(other.chunk(index).await.unwrap() == party.chunk(index));
    }
    assert!(before <= lapsed);
    assert_eq!(helper.media.transfers().sent, lapsed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_who_only_watches_sends_nothing() {
    let mut party = Party::of(6, 1).await;
    let watcher = party.join(2, WATCHES).await;
    let everyone = [watcher.clone(), party.guests[&1].media.clone()];
    for index in 0..6 {
        for guest in &everyone {
            assert!(guest.chunk(index).await.unwrap() == party.chunk(index));
        }
    }
    assert_eq!(watcher.transfers().sent, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_back_after_a_drop_streams_on_under_its_new_id() {
    let party = Party::of(6, 2).await;
    let guest = &party.guests[&2].media;
    guest.chunk(0).await.unwrap();
    guest.dropped();
    party.host.left(ConnId(2));
    party.host.joined(ConnId(2), 7, "key 2".into());
    guest.rejoined(7);
    for index in 1..6 {
        assert!(guest.chunk(index).await.unwrap() == party.chunk(index));
    }
    assert!(
        party
            .host
            .viewers()
            .iter()
            .any(|viewer| viewer.member_id == 7 && viewer.streams)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chunk_outlives_the_first_person_to_ask_for_it() {
    let party = Party::of(3, 1).await;
    let guest = party.guests[&1].media.clone();
    let first = tokio::spawn({
        let guest = guest.clone();
        async move { guest.chunk(2).await }
    });
    let second = tokio::spawn({
        let guest = guest.clone();
        async move { guest.chunk(2).await }
    });
    sleep(Duration::from_millis(2)).await;
    first.abort();
    assert!(second.await.unwrap().unwrap() == party.chunk(2));
    assert!(party.host.transfers().sent <= party.chunk(2).len() as u64);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_saved_over_while_shared_is_never_mixed_with_the_old_one() {
    // The host vouches for sixteen chunks when the first is asked for, and may still serve those.
    let party = Party::of(18, 1).await;
    let guest = &party.guests[&1].media;
    guest.chunk(0).await.unwrap();
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(party.file.path())
        .unwrap();
    file.write_all(b"more").unwrap();
    file.sync_all().unwrap();
    let after = timeout(Duration::from_secs(2), guest.chunk(17)).await;
    assert!(!matches!(after, Ok(Ok(_))));
}

#[test]
fn a_session_dropped_outside_the_runtime_still_stops_sharing() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let file = saved(&film(1));
    let (out, _sends) = mpsc::unbounded_channel();
    let shared = SharedFile::open(file.path()).unwrap();
    let host = runtime
        .block_on(HostMedia::start(
            shared,
            MediaNetwork::Loopback,
            Permissions::default(),
            out,
        ))
        .unwrap();
    let fetch = host.fetch();
    drop(host);
    let closed = runtime.block_on(async {
        for _ in 0..200 {
            let request = FetchRequest {
                method: Method::GET,
                headers: HeaderMap::new(),
            };
            let mut body = fetch.fetch(fetch.source(), request).await.unwrap().body;
            if body.next().await.unwrap().is_err() {
                return true;
            }
            sleep(Duration::from_millis(10)).await;
        }
        false
    });
    assert!(closed);
}

#[test]
fn only_a_file_can_be_shared() {
    let folder = tempfile::tempdir().unwrap();
    assert_eq!(
        SharedFile::open(folder.path()).err(),
        Some(FileError::NotAVideo)
    );
    assert_eq!(
        SharedFile::open(saved(b"").path()).err(),
        Some(FileError::NotAVideo)
    );
    assert_eq!(
        SharedFile::open(&folder.path().join("missing.mkv")).err(),
        Some(FileError::Open)
    );
}

fn route(port: u16) -> Route {
    Route {
        id: SecretKey::generate().public(),
        addrs: vec![SocketAddr::from(([192, 168, 1, 20], port))],
    }
}

fn card(member_id: u32) -> Card {
    Card {
        member_id,
        route: route(5_000),
        helps: true,
    }
}

#[tokio::test]
async fn a_lease_counts_from_the_question_and_each_answer_works_once() {
    let access = Access::guest(true);
    let friend = card(3);
    let to = friend.route.id;
    access.set_peers(vec![card(0), friend]);
    let start = Instant::now();
    assert!(
        !access.may_send(to, start),
        "nothing before the first lease"
    );
    let nonce = access.renew(start).unwrap();
    access.renewed(nonce + 1);
    assert!(!access.may_send(to, start), "an answer to nothing");
    access.renewed(nonce);
    assert!(access.may_send(to, start + LEASE - Duration::from_millis(1)));
    assert!(!access.may_send(to, start + LEASE));
    let later = start + LEASE;
    access.renewed(nonce);
    assert!(!access.may_send(to, later), "the same answer again");
    let stranger = route(1_024).id;
    let nonce = access.renew(later).unwrap();
    access.renewed(nonce);
    assert!(access.may_send(to, later) && !access.may_send(stranger, later));
    access.set_sends(false);
    assert!(!access.may_send(to, later));
}

fn accept(generation: Generation, route: &Route, helps: bool) -> MediaUp {
    MediaUp::Accept {
        generation,
        route: route.clone(),
        helps,
    }
}

fn revoked(sends: &[(ConnId, MediaDown)], conn: u32) -> bool {
    sends
        .iter()
        .any(|(to, msg)| to.0 == conn && matches!(msg, MediaDown::Revoked { .. }))
}

fn ids(sends: &[(ConnId, MediaDown)], conn: u32) -> Option<Vec<EndpointId>> {
    sends.iter().rev().find_map(|(to, msg)| match msg {
        MediaDown::Peers { peers, .. } if to.0 == conn => {
            Some(peers.iter().map(|peer| peer.route.id).collect())
        }
        _ => None,
    })
}

#[test]
fn someone_stopped_stays_stopped_and_a_newcomer_then_waits_for_the_host() {
    let generation = Generation::new().unwrap();
    let mut book = Directory::new(generation, route(2_000), Permissions::default());
    book.joined(ConnId(1), 1, "ann".into());
    book.joined(ConnId(2), 2, "bo".into());
    let (ann, bo) = (route(3_000), route(4_000));
    book.message(ConnId(1), &accept(generation, &ann, false));
    book.message(ConnId(2), &accept(generation, &bo, false));
    assert!(revoked(&book.allow(2, false), 2));
    assert!(book.streams(ConnId(1), generation) && !book.streams(ConnId(2), generation));

    book.left(ConnId(2));
    book.joined(ConnId(3), 3, "bo".into());
    book.joined(ConnId(4), 4, "someone new".into());
    for conn in [3, 4] {
        let sends = book.message(ConnId(conn), &accept(generation, &route(4_001), false));
        assert!(revoked(&sends, conn));
    }
    book.left(ConnId(1));
    book.joined(ConnId(5), 5, "ann".into());
    let sends = book.message(ConnId(5), &accept(generation, &ann, false));
    assert!(ids(&sends, 5).is_some(), "someone the host never stopped");
    book.allow(4, true);
    let sends = book.message(ConnId(4), &accept(generation, &route(4_002), false));
    assert!(ids(&sends, 4).is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_short_digest_answer_is_asked_again_but_not_at_once() {
    let info = SharedInfo {
        generation: Generation::new().unwrap(),
        size: 4 * CHUNK,
    };
    let (up, mut asks) = mpsc::unbounded_channel();
    let guest = GuestMedia::start(info, 1, WATCHES, MediaNetwork::Loopback, up)
        .await
        .unwrap();
    let wanted = tokio::spawn({
        let node = guest.node();
        async move { node.vouched(3).await }
    });
    let empty = MediaDown::Digests {
        generation: info.generation,
        first: 0,
        digests: Vec::new(),
    };
    let mut asked = 0;
    let _ = timeout(Duration::from_millis(500), async {
        while let Some(msg) = asks.recv().await {
            if matches!(msg, MediaUp::Digests { .. }) {
                asked += 1;
                guest.message(empty.clone());
            }
        }
    })
    .await;
    assert_eq!(asked, 1);
    let again =
        async { while !matches!(asks.recv().await, Some(MediaUp::Digests { first: 0, .. })) {} };
    timeout(SOON, again).await.unwrap();
    wanted.abort();
}

/// On a slow line the chunk itself keeps the party's connection waiting for seconds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_digest_is_asked_for_before_the_chunk_arrives() {
    let host = links::bind(MediaNetwork::Loopback).await.unwrap();
    let info = SharedInfo {
        generation: Generation::new().unwrap(),
        size: 4 * CHUNK,
    };
    let (up, mut asks) = mpsc::unbounded_channel();
    let guest = GuestMedia::start(info, 1, WATCHES, MediaNetwork::Loopback, up)
        .await
        .unwrap();
    guest.message(MediaDown::Peers {
        generation: info.generation,
        peers: vec![Card {
            member_id: 0,
            route: links::route(&host, MediaNetwork::Loopback),
            helps: true,
        }],
    });
    // Hears the ask and never answers.
    let silent = tokio::spawn(async move {
        let conn = host.accept().await.unwrap().await.unwrap();
        let ask = conn.accept_bi().await.unwrap();
        std::future::pending::<()>().await;
        drop(ask);
    });
    let node = guest.node();
    let wanted = tokio::spawn(async move { node.chunk(3).await });
    let digests =
        async { while !matches!(asks.recv().await, Some(MediaUp::Digests { first: 0, .. })) {} };
    timeout(SOON, digests).await.expect("asked at once");
    assert!(!wanted.is_finished());
    wanted.abort();
    silent.abort();
}

#[tokio::test]
async fn digests_the_host_knows_do_not_wait_for_the_file() {
    let endpoint = links::bind(MediaNetwork::Loopback).await.unwrap();
    let file = saved(&film(10));
    let (out, mut sends) = mpsc::unbounded_channel();
    let host = HostMedia::on(
        Links::new(endpoint, MediaNetwork::Loopback),
        SharedFile::open(file.path()).unwrap(),
        Permissions::default(),
        out,
    )
    .unwrap();
    let generation = host.info().generation;
    let conn = ConnId(1);
    host.joined(conn, 1, "ann".into());
    host.message(conn, &accept(generation, &route(3_000), false));
    let mut answer = async |first| {
        host.message(conn, &MediaUp::Digests { generation, first });
        let heard = async {
            loop {
                if let Some((_, MediaDown::Digests { first, digests, .. })) = sends.recv().await {
                    return (first, digests.len());
                }
            }
        };
        timeout(Duration::from_secs(2), heard).await.ok()
    };
    assert_eq!(answer(0).await, Some((0, 64)));
    let _busy = host.digesting();
    assert_eq!(answer(0).await, Some((0, 64)));
    assert_eq!(answer(8).await, None);
}

/// Each batch is read once, however often it is asked for meanwhile.
#[tokio::test]
async fn one_guest_asking_for_many_digests_leaves_room_for_the_others() {
    let endpoint = links::bind(MediaNetwork::Loopback).await.unwrap();
    let file = saved(&film(20));
    let (out, mut sends) = mpsc::unbounded_channel();
    let host = HostMedia::on(
        Links::new(endpoint, MediaNetwork::Loopback),
        SharedFile::open(file.path()).unwrap(),
        Permissions::default(),
        out,
    )
    .unwrap();
    let generation = host.info().generation;
    let (greedy, other) = (ConnId(1), ConnId(2));
    for (conn, who) in [(greedy, "ann"), (other, "bob")] {
        host.joined(conn, conn.0, who.into());
        host.message(conn, &accept(generation, &route(3_000), false));
    }
    let ask = |conn, first| host.message(conn, &MediaUp::Digests { generation, first });
    let node = host.node();
    let wake = node.disk().0.stall();
    for first in [0, 8, 16, 0, 8] {
        ask(greedy, first);
    }
    sleep(Duration::from_millis(50)).await;
    assert_eq!(host.digesting_for(), 1);
    ask(other, 16);
    sleep(Duration::from_millis(50)).await;
    assert_eq!(host.digesting_for(), 2);
    drop(wake);

    let mut answers = Vec::new();
    let mut heard = async |wait| {
        let answer = async {
            loop {
                if let Some((conn, MediaDown::Digests { first, .. })) = sends.recv().await {
                    return (conn, first);
                }
            }
        };
        timeout(wait, answer).await.ok()
    };
    for _ in 0..4 {
        answers.push(heard(SOON).await.expect("everyone is answered"));
    }
    answers.sort_unstable();
    let all = [(greedy, 0), (greedy, 8), (greedy, 16), (other, 16)];
    assert_eq!(answers, all);
    assert_eq!(heard(Duration::from_millis(200)).await, None);
    assert_eq!(host.digesting_for(), 0);
}

/// The system can't stop a read it was given, so one after another given up on would pile up.
#[tokio::test]
async fn asks_given_up_on_leave_the_line_for_the_disk() {
    let party = Party::new(9).await;
    let node = party.host.node();
    let (file, reads) = node.disk();
    let wake = file.stall();
    for _ in 0..3 {
        let given_up: Vec<_> = (0..8).map(|index| node.read(index, false)).collect();
        sleep(Duration::from_millis(50)).await;
        drop(given_up);
    }
    sleep(Duration::from_millis(50)).await;
    assert_eq!(reads.available_permits(), 0, "those under way go on");
    let wanted = tokio::spawn({
        let node = node.clone();
        async move { node.chunk(8).await }
    });
    sleep(Duration::from_millis(50)).await;
    assert!(!wanted.is_finished());
    drop(wake);
    let bytes = timeout(SOON, wanted).await.expect("its turn comes");
    assert!(bytes.unwrap().unwrap() == party.chunk(8));
    let over = async {
        while reads.available_permits() < node::READS {
            sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(SOON, over).await.expect("every place is free");
}

#[test]
fn someone_stopped_stays_stopped_when_the_host_shares_another_file() {
    let permissions = Permissions::default();
    let mut first = Directory::new(
        Generation::new().unwrap(),
        route(2_000),
        permissions.clone(),
    );
    first.joined(ConnId(1), 1, "ann".into());
    first.joined(ConnId(2), 2, "bo".into());
    first.allow(2, false);

    let generation = Generation::new().unwrap();
    let mut next = Directory::new(generation, route(2_001), permissions);
    for (conn, who) in [(1, "ann"), (2, "bo"), (3, "someone new")] {
        next.joined(ConnId(conn), conn, who.into());
        let theirs = route(3_000 + conn as u16);
        next.message(ConnId(conn), &accept(generation, &theirs, false));
    }
    let streams = [1, 2, 3].map(|conn| next.streams(ConnId(conn), generation));
    assert_eq!(streams, [true, false, false]);
}

#[test]
fn a_party_too_long_to_remember_lets_nobody_new_stream_but_can_still_stop_anyone() {
    let generation = Generation::new().unwrap();
    let mut book = Directory::new(generation, route(2_000), Permissions::default());
    for id in 1..=300 {
        book.joined(ConnId(id), id, format!("key {id}"));
    }
    let allowed = |book: &Directory, id| {
        let viewers = book.viewers();
        viewers.iter().any(|v| v.member_id == id && v.allowed)
    };
    assert!(allowed(&book, 1) && allowed(&book, 256));
    assert!(!allowed(&book, 257) && !allowed(&book, 300));
    book.allow(1, false);
    assert!(!allowed(&book, 1));
}

#[tokio::test(start_paused = true)]
async fn a_send_is_forbidden_the_moment_the_host_or_the_lease_says_so() {
    let friend = route(3_000);
    let cards = vec![Card {
        member_id: 2,
        route: friend.clone(),
        helps: true,
    }];
    let access = Access::guest(true);
    let nonce = access.renew(tokio::time::Instant::now()).unwrap();
    access.renewed(nonce);
    access.set_peers(cards.clone());
    let began = tokio::time::Instant::now();
    access.forbidden(friend.id).await;
    assert_eq!(began.elapsed(), LEASE);

    let host = Access::host();
    host.set_peers(cards);
    let began = tokio::time::Instant::now();
    let taken_back = async {
        sleep(Duration::from_millis(30)).await;
        host.set_peers(Vec::new());
    };
    tokio::join!(host.forbidden(friend.id), taken_back);
    assert_eq!(began.elapsed(), Duration::from_millis(30));
}

#[test]
fn stopping_someone_covers_every_connection_they_have_or_had() {
    let generation = Generation::new().unwrap();
    let mut book = Directory::new(generation, route(2_000), Permissions::default());
    for (conn, who) in [(1, "bo"), (2, "bo"), (3, "ann"), (4, "cy")] {
        book.joined(ConnId(conn), conn, who.into());
        let theirs = route(3_000 + conn as u16);
        book.message(ConnId(conn), &accept(generation, &theirs, false));
        assert!(book.streams(ConnId(conn), generation));
    }
    let sends = book.allow(1, false);
    assert!(revoked(&sends, 1) && revoked(&sends, 2));
    assert!(!book.streams(ConnId(1), generation) && !book.streams(ConnId(2), generation));
    assert!(book.streams(ConnId(3), generation));

    // Stopped a moment after dropping out.
    book.left(ConnId(4));
    book.allow(4, false);
    book.joined(ConnId(5), 5, "cy".into());
    let sends = book.message(ConnId(5), &accept(generation, &route(3_005), false));
    assert!(revoked(&sends, 5));
}

#[test]
fn nobody_streams_under_someone_elses_key_even_after_they_left() {
    let generation = Generation::new().unwrap();
    let mut book = Directory::new(generation, route(2_000), Permissions::default());
    book.joined(ConnId(1), 1, "ann".into());
    book.joined(ConnId(2), 2, "bo".into());
    let ann = route(3_000);
    book.message(ConnId(1), &accept(generation, &ann, false));

    // Back before the host noticed the old connection was dead.
    book.joined(ConnId(3), 3, "ann".into());
    let sends = book.message(ConnId(3), &accept(generation, &ann, false));
    assert!(ids(&sends, 3).is_some());
    assert!(!book.streams(ConnId(1), generation) && book.streams(ConnId(3), generation));

    book.left(ConnId(1));
    book.left(ConnId(3));
    let sends = book.message(ConnId(2), &accept(generation, &ann, false));
    assert!(revoked(&sends, 2));
    book.joined(ConnId(4), 4, "ann".into());
    let sends = book.message(ConnId(4), &accept(generation, &ann, false));
    assert!(ids(&sends, 4).is_some());
}

#[test]
fn addresses_go_only_to_those_who_exchange_chunks() {
    let generation = Generation::new().unwrap();
    let host = route(2_000);
    let mut book = Directory::new(generation, host.clone(), Permissions::default());
    let routes = [route(3_000), route(3_001), route(3_002)];
    for (at, helps) in [false, false, true].into_iter().enumerate() {
        let conn = ConnId(at as u32 + 1);
        book.joined(conn, conn.0, format!("key {at}"));
        book.message(conn, &accept(generation, &routes[at], helps));
    }
    let everyone = routes.iter().map(|route| route.id).collect();
    let sends = book.reached(&everyone);
    assert_eq!(ids(&sends, 1).unwrap(), [host.id, routes[2].id]);
    assert_eq!(
        ids(&sends, 3).unwrap(),
        [host.id, routes[0].id, routes[1].id]
    );
    // Nobody can answer under a key someone else already streams with.
    book.joined(ConnId(9), 9, "copycat".into());
    let sends = book.message(ConnId(9), &accept(generation, &routes[2], true));
    assert!(revoked(&sends, 9));
    let old = Generation::new().unwrap();
    assert!(revoked(
        &book.message(ConnId(1), &accept(old, &routes[0], false)),
        1
    ));
}

#[test]
fn only_addresses_another_machine_could_have_are_dialled() {
    let direct = |addr: &str| usable(addr.parse().unwrap(), MediaNetwork::Direct);
    for good in [
        "192.168.1.4:5000",
        "81.2.69.160:40000",
        "[2a00:1450::1]:5000",
    ] {
        assert!(direct(good), "{good}");
    }
    for bad in [
        "127.0.0.1:5000",
        "[::ffff:127.0.0.1]:5000",
        "[::1]:5000",
        "0.0.0.0:5000",
        "255.255.255.255:5000",
        "224.0.0.1:5000",
        "169.254.169.254:5000",
        "[fe80::1]:5000",
        "[ff02::1]:5000",
        "192.168.1.1:53",
    ] {
        assert!(!direct(bad), "{bad}");
    }
}

#[test]
fn oversized_and_unknown_media_messages_are_refused() {
    let generation = Generation::new().unwrap();
    let mut crowded = route(5_000);
    crowded.addrs = vec![crowded.addrs[0]; MAX_ADDRS + 1];
    let up = |msg| decode_up(&encode(&Up::Media { msg })).is_ok();
    assert!(up(accept(generation, &route(5_000), true)));
    assert!(!up(accept(generation, &crowded, true)));
    assert!(!up(MediaUp::Digests {
        generation,
        first: u64::MAX
    }));
    let down = |msg| decode_down(&encode(&Down::Media { msg })).is_ok();
    let digests = |count| MediaDown::Digests {
        generation,
        first: 0,
        digests: vec![Digest::of(b"chunk"); count],
    };
    assert!(down(digests(64)) && !down(digests(65)));
    let peers = |count| MediaDown::Peers {
        generation,
        peers: vec![card(1); count],
    };
    assert!(down(peers(8)) && !down(peers(9)));
    let line = encode(&Up::Media {
        msg: MediaUp::Leave { generation },
    });
    assert!(decode_up(&line.replace("leave", "read_file")).is_err());
    assert!(decode_up(&line.replace("\"m\"", "\"path\":\"/etc\",\"m\"")).is_err());
}

#[test]
fn an_ask_says_where_to_go_on_and_whether_a_picture_waits() {
    let ask = Ask {
        generation: Generation::new().unwrap(),
        index: 1 << 40,
        offset: 3 * PIECE_BYTES as u32,
        urgent: true,
    };
    assert_eq!(Ask::decode(ask.encode()), Some(ask));
    let between = Ask { offset: 5, ..ask };
    assert_eq!(Ask::decode(between.encode()), None);
    let mut unknown = ask.encode();
    unknown[Ask::LEN - 1] = 2;
    assert_eq!(Ask::decode(unknown), None);
}

#[test]
fn a_chunk_is_cut_into_pieces_and_the_last_may_be_short() {
    let len = 2 * PIECE_BYTES + 5;
    let sizes = (0..pieces(len)).map(|at| piece_len(len, at));
    assert!(sizes.eq([PIECE_BYTES, PIECE_BYTES, 5]));
    assert_eq!(pieces(CHUNK as usize), PIECES);
    assert_eq!(Digest::of_pieces(&vec![1; len]).len(), 3);
}

/// Taking turns by index would move four chunks in five when a fifth helper comes.
#[test]
fn a_helper_who_comes_or_goes_moves_only_their_own_chunks() {
    const CHUNKS: u64 = 2_000;
    let generation = Generation::new().unwrap();
    let ids = [(); 5].map(|()| SecretKey::generate().public());
    let owners = |ids: &[EndpointId]| {
        (0..CHUNKS)
            .map(|index| owner(generation, index, ids.iter().copied()).unwrap())
            .collect::<Vec<_>>()
    };
    let (four, five) = (owners(&ids[..4]), owners(&ids));
    let moved = four.iter().zip(&five).filter(|(a, b)| a != b);
    let moved = moved.map(|(_, to)| *to).collect::<Vec<_>>();
    assert!(moved.iter().all(|to| *to == ids[4]), "only to who came");
    let share = moved.len() as f64 / CHUNKS as f64;
    assert!((0.14..0.26).contains(&share), "{share}");

    let left = owners(&ids[1..]);
    assert!(
        five.iter()
            .zip(&left)
            .all(|(before, after)| before == after || *before == ids[0])
    );
    let mut shuffled = ids;
    shuffled.reverse();
    assert_eq!(owners(&shuffled), five, "whatever order they are named in");
    assert_eq!(owner(generation, 0, []), None);
}

/// A host whose answers the test writes itself.
struct ByHand {
    film: Vec<u8>,
    info: SharedInfo,
    host: iroh::Endpoint,
    guest: Arc<GuestMedia>,
    ups: UnboundedReceiver<MediaUp>,
}

impl ByHand {
    async fn new(chunks: u64) -> Self {
        let film = film(chunks);
        let info = SharedInfo {
            generation: Generation::new().unwrap(),
            size: film.len() as u64,
        };
        let (up, ups) = mpsc::unbounded_channel();
        let guest = GuestMedia::start(info, 1, WATCHES, MediaNetwork::Loopback, up);
        Self {
            film,
            info,
            host: links::bind(MediaNetwork::Loopback).await.unwrap(),
            guest: Arc::new(guest.await.unwrap()),
            ups,
        }
    }

    fn grant(&self) {
        self.guest.message(MediaDown::Peers {
            generation: self.info.generation,
            peers: vec![Card {
                member_id: 0,
                route: links::route(&self.host, MediaNetwork::Loopback),
                helps: true,
            }],
        });
    }

    async fn connected(&self) -> iroh::endpoint::Connection {
        let conn = async { self.host.accept().await.unwrap().await.unwrap() };
        timeout(SOON, conn).await.unwrap()
    }

    /// Answers every question for digests until `work` is done.
    async fn vouching<T>(&mut self, work: impl Future<Output = T>) -> T {
        tokio::pin!(work);
        loop {
            tokio::select! {
                done = &mut work => return done,
                Some(up) = self.ups.recv() => {
                    if let MediaUp::Digests { generation, first } = up {
                        let from = (first * CHUNK) as usize;
                        let to = self.film.len().min(from + 8 * CHUNK as usize);
                        self.guest.message(MediaDown::Digests {
                            generation,
                            first,
                            digests: self.film[from..to]
                                .chunks(PIECE_BYTES)
                                .map(Digest::of)
                                .collect(),
                        });
                    }
                }
            }
        }
    }
}

type Stream = (iroh::endpoint::SendStream, iroh::endpoint::RecvStream, Ask);

async fn asked(conn: &iroh::endpoint::Connection) -> Stream {
    let hear = async {
        let (send, mut recv) = conn.accept_bi().await.unwrap();
        let mut ask = [0; Ask::LEN];
        recv.read_exact(&mut ask).await.unwrap();
        (send, recv, Ask::decode(ask).unwrap())
    };
    timeout(SOON, hear).await.expect("asked")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_transfer_that_breaks_off_goes_on_from_the_first_piece_still_missing() {
    let mut party = ByHand::new(2).await;
    party.grant();
    let conn = party.connected().await;
    let (film, node) = (party.film.clone(), party.guest.node());
    let wanted = tokio::spawn({
        let node = node.clone();
        async move { node.chunk(0).await }
    });
    let serve = async {
        let (mut send, _recv, ask) = asked(&conn).await;
        assert_eq!((ask.index, ask.offset), (0, 0));
        send.write_all(&[Answer::Chunk as u8]).await.unwrap();
        // Three pieces and a bit, then nothing.
        send.write_all(&film[..3 * PIECE_BYTES + 100])
            .await
            .unwrap();
        while node.held(0) < 3 {
            sleep(Duration::from_millis(5)).await;
        }
        send.reset(0u32.into()).unwrap();

        let (mut send, _recv, ask) = asked(&conn).await;
        assert_eq!((ask.index, ask.offset as usize), (0, 3 * PIECE_BYTES));
        send.write_all(&[Answer::Chunk as u8]).await.unwrap();
        send.write_all(&film[3 * PIECE_BYTES..CHUNK as usize])
            .await
            .unwrap();
        send.finish().unwrap();
        wanted.await.unwrap().unwrap()
    };
    let bytes = party.vouching(serve).await;
    assert!(bytes == film[..CHUNK as usize]);
    let moved = party.guest.transfers();
    assert_eq!((moved.from_host, moved.wasted), (CHUNK, 100));
}

/// What nobody vouched for never shows, even when the pieces before it were right.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_piece_never_shows_and_the_right_ones_before_it_do() {
    let mut party = ByHand::new(2).await;
    party.grant();
    let conn = party.connected().await;
    let (film, node) = (party.film.clone(), party.guest.node());
    let serve = async {
        let reading = node.read(0, true);
        let (mut send, _recv, ask) = asked(&conn).await;
        assert!(ask.urgent);
        send.write_all(&[Answer::Chunk as u8]).await.unwrap();
        send.write_all(&film[..2 * PIECE_BYTES]).await.unwrap();
        send.write_all(&vec![7; PIECE_BYTES]).await.unwrap();
        for at in 0..2 {
            let from = at * PIECE_BYTES;
            assert!(reading.piece(at).await.unwrap() == film[from..from + PIECE_BYTES]);
        }
        let wrong = timeout(Duration::from_secs(1), reading.piece(2)).await;
        assert!(!matches!(wrong, Ok(Ok(_))));
    };
    party.vouching(serve).await;
    assert_eq!(party.guest.transfers().rejected, 1);
    assert_eq!(node.held(0), 2);
}

/// Loaded ahead first, then the player jumps there before anyone answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ask_still_waiting_is_made_again_once_a_picture_waits_for_it() {
    let mut party = ByHand::new(2).await;
    party.grant();
    let conn = party.connected().await;
    let node = party.guest.node();
    let serve = async {
        let ahead = node.read(1, false);
        let (_send, mut recv, ask) = asked(&conn).await;
        assert!(!ask.urgent);
        let _now = node.read(1, true);
        let (_send, _recv, ask) = asked(&conn).await;
        assert_eq!((ask.index, ask.urgent), (1, true));
        assert_eq!(recv.read(&mut [0]).await.unwrap(), None);
        drop(ahead);
    };
    party.vouching(serve).await;
}

/// The player reads on into a chunk that was loaded ahead, without asking for it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chunk_on_its_way_hurries_once_the_player_gets_there() {
    let mut party = ByHand::new(2).await;
    party.grant();
    let conn = party.connected().await;
    let (node, fetch) = (party.guest.node(), party.guest.fetch());
    let serve = async {
        let _ahead = node.read(1, false);
        let (_send, _recv, ask) = asked(&conn).await;
        assert!(!ask.urgent);
        let loading = node.loading();
        fetch.hurry(0);
        assert_eq!(node.loading(), loading, "nothing new is asked for");
        fetch.hurry(1);
        let (_send, _recv, ask) = asked(&conn).await;
        assert_eq!((ask.index, ask.urgent), (1, true));
    };
    party.vouching(serve).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_piece_plays_before_the_rest_of_its_chunk_is_here() {
    let upload = Arc::new(Upload(CHUNK / 2));
    let endpoint = links::bind_paced(MediaNetwork::Loopback, upload)
        .await
        .unwrap();
    let mut party = Party::on(Links::new(endpoint, MediaNetwork::Loopback), 2);
    let guest = party.join(1, WATCHES).await;
    linked(&guest).await;
    let (first, whole) = first_and_whole(&party, &guest, 0).await;
    assert!(whole > Duration::from_secs(1), "slow enough: {whole:?}");
    assert!(first < whole / 3, "{first:?} of {whole:?}");
}

/// A helper passes on what it gets as it gets it, or whoever asks it would wait for the whole
/// chunk after all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_helper_passes_a_piece_on_before_it_has_the_chunk() {
    let upload = Arc::new(Upload(CHUNK / 2));
    let endpoint = links::bind_paced(MediaNetwork::Loopback, upload)
        .await
        .unwrap();
    let mut party = Party::on(Links::new(endpoint, MediaNetwork::Loopback), 16);
    for id in 1..=2 {
        party.join(id, HELPS).await;
    }
    party.settled().await;
    let theirs = party.owned_by(2)[0];
    let guest = &party.guests[&1].media;
    let (first, whole) = first_and_whole(&party, guest, theirs).await;
    assert!(first < whole / 3, "{first:?} of {whole:?}");
    assert!(guest.transfers().from_helpers > 0);
}

async fn linked(guest: &GuestMedia) {
    let linked = async {
        while guest.node_links() == 0 {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(SOON, linked).await.expect("the party links up");
}

/// How long the player waits for the first bytes of chunk `index`, and for the last.
async fn first_and_whole(party: &Party, guest: &GuestMedia, index: u64) -> (Duration, Duration) {
    let began = Instant::now();
    let fetch = guest.fetch();
    let mut headers = HeaderMap::new();
    let (from, len) = (index * CHUNK, party.chunk(index).len() as u64);
    let range = format!("bytes={from}-{}", from + len - 1);
    headers.insert(header::RANGE, range.parse().unwrap());
    let request = FetchRequest {
        method: Method::GET,
        headers,
    };
    let mut parts = fetch.fetch(fetch.source(), request).await.unwrap().body;
    let mut bytes = parts.next().await.unwrap().unwrap().to_vec();
    let first = began.elapsed();
    assert_eq!(bytes.len(), PIECE_BYTES);
    while let Some(part) = parts.next().await {
        bytes.extend_from_slice(&part.unwrap());
    }
    assert!(bytes == party.chunk(index));
    (first, began.elapsed())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_film_agreed_to_has_its_start_and_its_end_here_before_it_opens() {
    let mut party = Party::new(20).await;
    let guest = party.join(1, WATCHES).await;
    guest.preload();
    let node = guest.node();
    let last = pieces(party.chunk(19).len());
    let here = async {
        while node.held(0) < PIECES || node.held(19) < last {
            sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(SOON, here).await.expect("both here");
    let sent = party.host.transfers().sent;
    assert_eq!(sent, (party.chunk(0).len() + party.chunk(19).len()) as u64);
    // Opening it asks for neither again.
    assert!(guest.chunk(0).await.unwrap() == party.chunk(0));
    assert!(guest.chunk(19).await.unwrap() == party.chunk(19));
    assert_eq!(party.host.transfers().sent, sent);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loading_ahead_stops_when_the_host_takes_the_film_back_and_ends_with_the_guest() {
    let mut party = ByHand::new(3).await;
    party.guest.preload();
    party.grant();
    let conn = party.connected().await;
    let serve = async {
        let mut asks = Vec::new();
        for _ in 0..2 {
            asks.push(asked(&conn).await);
        }
        let mut indexes = asks.iter().map(|(_, _, ask)| ask.index).collect::<Vec<_>>();
        indexes.sort_unstable();
        assert_eq!(indexes, [0, 2]);
        assert!(asks.iter().all(|(_, _, ask)| !ask.urgent));
    };
    party.vouching(serve).await;

    let generation = party.info.generation;
    party.guest.message(MediaDown::Revoked { generation });
    timeout(SOON, conn.closed()).await.expect("cut off");
    let node = party.guest.node();
    assert_eq!((node.held(0), node.held(2)), (0, 0));

    // Granted again, it goes on by itself.
    party.grant();
    let conn = party.connected().await;
    let again = async { asked(&conn).await };
    party.vouching(again).await;

    let left = Arc::downgrade(&node);
    drop((node, party.guest));
    let gone = async {
        while left.strong_count() > 0 {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(SOON, gone).await.expect("nothing goes on loading");
}

/// Behind a slow router the first link can take longer than all the tries together.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loading_ahead_waits_for_a_way_to_the_film() {
    let mut party = ByHand::new(3).await;
    let node = party.guest.node();
    party.guest.preload();
    // Granted, but the host has yet to pick up.
    party.grant();
    let vouched = async { tokio::join!(node.vouched(0), node.vouched(2)) };
    let digests = timeout(SOON, party.vouching(vouched)).await;
    let (first, last) = digests.expect("no need to wait for these");
    assert!(first.is_some() && last.is_some());
    sleep(Duration::from_millis(300)).await;
    assert_eq!((party.guest.node_links(), node.loading()), (0, 0));

    let conn = party.connected().await;
    let serve = async {
        let (one, other) = (asked(&conn).await, asked(&conn).await);
        let mut indexes = [one.2.index, other.2.index];
        indexes.sort_unstable();
        assert_eq!(indexes, [0, 2]);
    };
    party.vouching(serve).await;
}
