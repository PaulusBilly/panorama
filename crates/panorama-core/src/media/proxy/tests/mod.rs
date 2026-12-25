//! Test equivalents from `tests/unit/media-proxy.test.ts`.
mod candidates;
mod failures;
mod faults;
mod fixture;
mod identity;
mod integrity;
mod outage;
mod read_ahead;
mod regression;
mod resume;
mod subtitles;
mod upstream;
use super::*;
use bytes::Bytes;
use fixture::*;
use std::sync::atomic::Ordering;

/// What the policy asks for once measurements show that more connections help.
fn demand(handle: &SessionHandle, connections: usize) {
    lock(&handle.session.state).demand = connections;
}

#[tokio::test(start_paused = true)]
async fn serves_exact_byte_ranges_assembled_from_parallel_upstream_requests() {
    let fixture = Fixture::new();
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    demand(&handle, 3);
    assert_eq!(handle.stats().parallel, 3);
    let whole = drive_real(async {
        reqwest::get(&handle.url)
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap()
    })
    .await;
    assert_eq!(whole, fixture.0.bytes);
    let middle = drive_real(
        reqwest::Client::new()
            .get(&handle.url)
            .header("Range", "bytes=4194000-6300000")
            .send(),
    )
    .await
    .unwrap();
    assert_eq!(middle.status(), 206);
    assert_eq!(
        middle.headers()["content-range"],
        format!("bytes 4194000-6300000/{}", fixture.0.bytes.len())
    );
    assert_eq!(
        drive(middle.bytes()).await.unwrap(),
        fixture.0.bytes.slice(4_194_000..6_300_001)
    );
    assert!(
        fixture
            .ranges()
            .iter()
            .filter(|range| !range.starts_with("bytes=0-"))
            .count()
            > 3
    );
    assert_eq!(
        handle.stats().size_bytes,
        Some(fixture.0.bytes.len() as u64)
    );
    assert!(!handle.stats().transfer_demanded);
    assert_eq!(handle.stats().download_mbps, None);
    drive(proxy.close()).await;
}
#[tokio::test(start_paused = true)]
async fn abandons_silently_stalled_upstream_requests_and_still_delivers_every_byte() {
    let fixture = Fixture::new();
    lock(&fixture.0.faults).stalls = 3;
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    assert_eq!(
        drive(read(&handle, 0, fixture.0.bytes.len() as u64 - 1))
            .await
            .unwrap(),
        fixture.0.bytes
    );
    assert_eq!(fixture.0.held.load(Ordering::SeqCst), 3);
    drive(proxy.close()).await;
}
#[tokio::test(start_paused = true)]
async fn recovers_a_throttled_probe_within_the_same_playback_request() {
    let fixture = Fixture::new();
    lock(&fixture.0.faults).probe_throttle = true;
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    let events = Arc::new(Mutex::new(Vec::new()));
    let recorder = events.clone();
    proxy.set_event_sink(Some(Arc::new(move |event| lock(&recorder).push(event))));
    let response = drive_real(reqwest::get(&handle.url)).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(drive_real(response.bytes()).await.unwrap(), fixture.0.bytes);
    assert_eq!(fixture.0.opening.load(Ordering::SeqCst), 2);
    assert!(lock(&events).iter().any(|event| matches!(
        event,
        MediaProxyEvent::Probe {
            result: ProbeResult::Ranged,
            ..
        }
    )));
    assert_eq!(
        lock(&handle.session.state).mode,
        Some(session::Mode::Ranged)
    );
    drive(proxy.close()).await;
}
#[tokio::test(start_paused = true)]
async fn refreshes_an_expired_redirect_target_once_instead_of_per_range() {
    let fixture = Fixture::new();
    lock(&fixture.0.faults).expire = Some(403);
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    assert_eq!(
        drive(read(&handle, 0, fixture.0.bytes.len() as u64 - 1))
            .await
            .unwrap(),
        fixture.0.bytes
    );
    assert_eq!(fixture.0.resolver_hits.load(Ordering::SeqCst), 2);
    drive(proxy.close()).await;
}
/// The player opens a film by reading its start, jumping to the index at the end, and
/// coming back. Each jump used to reset a request in flight, so a real host saw a new
/// connection per jump (9 to 14 per film in the 13 December 2026 log).
#[tokio::test(start_paused = true)]
async fn opening_jumps_let_requests_in_flight_finish_on_one_connection() {
    let fixture = Fixture::sized(16 * 1_048_576);
    lock(&fixture.0.faults).part_time = Duration::from_millis(5);
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    let size = fixture.0.bytes.len() as u64;
    let bytes = &fixture.0.bytes;
    assert_eq!(
        drive(read(&handle, 0, 65_535)).await.unwrap(),
        bytes.slice(0..65_536)
    );
    assert_eq!(
        drive(read(&handle, size - 65_536, size - 1)).await.unwrap(),
        bytes.slice(size as usize - 65_536..)
    );
    assert_eq!(
        drive(read(&handle, 0, 4 * CHUNK_BYTES - 1)).await.unwrap(),
        bytes.slice(0..4 * CHUNK_BYTES as usize)
    );
    assert_eq!(
        fixture.0.abandoned.load(Ordering::SeqCst),
        0,
        "{:?}",
        fixture.ranges()
    );
    // One connection, and one more for the chunk a jump lands on.
    assert!(fixture.0.peak.load(Ordering::SeqCst) <= 2);
    drive(proxy.close()).await;
}
/// Friends share one upload, so what a seek left behind would only hold up what it needs.
#[tokio::test(start_paused = true)]
async fn a_seek_stops_what_friends_were_sending_for_the_old_place() {
    let fixture = Fixture::sized(64 * 1_048_576);
    lock(&fixture.0.faults).part_time = Duration::from_millis(100);
    let (_dir, mut proxy, handle) = drive(setup_from_peers(&fixture)).await;
    handle.set_read_ahead(sample(1.0, true));
    drive(read(&handle, 0, 65_535)).await.unwrap();
    until(|| fixture.0.open.load(Ordering::SeqCst) > 0).await;
    let far = 30 * CHUNK_BYTES;
    let bytes = drive(read(&handle, far, far + 65_535)).await.unwrap();
    assert_eq!(
        bytes,
        fixture.0.bytes.slice(far as usize..far as usize + 65_536)
    );
    assert!(
        fixture.0.abandoned.load(Ordering::SeqCst) > 0,
        "{:?}",
        fixture.ranges()
    );
    let before = |index: &u64| *index < 30;
    assert_eq!(
        lock(&handle.session.state)
            .chunks
            .iter()
            .filter(|(index, chunk)| before(index) && lock(&chunk.data).complete.is_none())
            .count(),
        0
    );
    drive(proxy.close()).await;
}
/// Between one chunk and the next a friend would have nothing to send for a whole round trip.
#[tokio::test(start_paused = true)]
async fn a_party_opens_on_two_requests_and_a_server_on_one() {
    let fixture = Fixture::new();
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    assert_eq!(handle.stats().parallel, 1);
    drive(proxy.close()).await;
    let (_dir, mut proxy, handle) = drive(setup_from_peers(&fixture)).await;
    assert_eq!(handle.stats().parallel, 2);
    handle.set_read_ahead(sample(1.0, true));
    assert_eq!(handle.stats().parallel, 2, "still short");
    handle.set_read_ahead(sample(60.0, false));
    assert_eq!(handle.stats().parallel, 1);
    drive(proxy.close()).await;
}
#[tokio::test(start_paused = true)]
async fn friends_hear_which_chunk_a_player_waits_for_and_servers_do_not() {
    let fixture = Fixture::sized(64 * 1_048_576);
    lock(&fixture.0.faults).part_time = Duration::from_millis(5);
    let at = |index: u64| {
        let start = index * CHUNK_BYTES;
        format!("bytes={start}-{}", start + CHUNK_BYTES - 1)
    };
    let (_dir, mut proxy, handle) = drive(setup_from_peers(&fixture)).await;
    drive(read(&handle, 0, CHUNK_BYTES - 1)).await.unwrap();
    until(|| fixture.ranges().contains(&at(1))).await;
    let far = 20 * CHUNK_BYTES;
    drive(read(&handle, far, far + 65_535)).await.unwrap();
    assert_eq!(*lock(&fixture.0.waited_for), [at(0), at(20)]);
    // With plenty loaded, reading on is not waiting; a jump still is.
    let reader = handle.session.add_reader(far).unwrap();
    let waits_at = |index: u64| {
        let mut state = lock(&handle.session.state);
        let reader = state.readers.get_mut(&reader.id).unwrap();
        reader.position = index * CHUNK_BYTES;
        state.waits_for(index)
    };
    assert!(waits_at(21));
    handle.set_read_ahead(sample(60.0, false));
    assert!(!waits_at(21) && waits_at(20));
    drop(reader);
    drive(proxy.close()).await;

    lock(&fixture.0.waited_for).clear();
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    drive(read(&handle, 0, 65_535)).await.unwrap();
    assert!(lock(&fixture.0.waited_for).is_empty());
    drive(proxy.close()).await;
}
/// What was asked for ahead of time waits behind everyone's else, until it is needed.
#[tokio::test(start_paused = true)]
async fn friends_hear_when_a_player_comes_to_wait_for_a_chunk_already_asked_for() {
    let fixture = Fixture::sized(64 * 1_048_576);
    // Slow enough that no chunk is whole before the end.
    lock(&fixture.0.faults).part_time = Duration::from_secs(1);
    let hurried = |index: u64| lock(&fixture.0.hurried).contains(&index);
    let (_dir, mut proxy, handle) = drive(setup_from_peers(&fixture)).await;
    handle.set_read_ahead(sample(60.0, false));
    drive(handle.session.prepare()).await.unwrap();
    let mut reader = handle.session.add_reader(0).unwrap();
    let mut reads_on_to = async |index: u64| {
        reader.position = index * CHUNK_BYTES;
        if let Some(at) = lock(&handle.session.state).readers.get_mut(&reader.id) {
            at.position = reader.position;
        }
        drive(reader.read(u64::MAX - 1)).await.unwrap();
    };
    reads_on_to(0).await;
    reads_on_to(1).await;
    assert!(!hurried(1), "plenty is loaded");

    handle.set_read_ahead(sample(1.0, true));
    assert!(hurried(1));
    let told = lock(&fixture.0.hurried).len();
    handle.set_read_ahead(sample(1.0, true));
    assert_eq!(lock(&fixture.0.hurried).len(), told, "once is enough");

    assert!(!hurried(2));
    reads_on_to(2).await;
    assert!(hurried(2));
    drop(reader);
    drive(proxy.close()).await;

    lock(&fixture.0.faults).part_time = Duration::ZERO;
    lock(&fixture.0.hurried).clear();
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    drive(read(&handle, 0, CHUNK_BYTES)).await.unwrap();
    assert!(lock(&fixture.0.hurried).is_empty(), "a server has no use");
    drive(proxy.close()).await;
}
/// A server that fails is left alone for seconds, then minutes. A friend who fails is not the
/// only one with the chunk.
#[tokio::test(start_paused = true)]
async fn a_friend_who_fails_does_not_make_the_next_ask_wait() {
    let fixture = Fixture::sized(32 * 1_048_576 + 123);
    let (_dir, mut proxy, handle) = drive(setup_from_peers(&fixture)).await;
    drive(read(&handle, 0, 65_535)).await.unwrap();
    lock(&fixture.0.faults).failed = true;
    let last = fixture.0.bytes.len() as u64 - 1;
    let tail = format!("bytes={}-", (last / CHUNK_BYTES) * CHUNK_BYTES);
    let (bytes, took) = finish(
        async {
            let failing = async {
                while fixture
                    .ranges()
                    .iter()
                    .filter(|range| range.starts_with(&tail))
                    .count()
                    < 3
                {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                lock(&fixture.0.faults).failed = false;
            };
            tokio::join!(read(&handle, last - 99, last), failing).0
        },
        Duration::from_secs(60),
    )
    .await;
    assert_eq!(bytes.unwrap().len(), 100);
    assert!(took < Duration::from_secs(6), "{took:?}");
    assert!(lock(&handle.session.state).paused_until <= tokio::time::Instant::now());
    drive(proxy.close()).await;
}
#[tokio::test(start_paused = true)]
async fn uses_one_connection_when_the_player_has_plenty_buffered_and_several_when_the_policy_asks()
{
    let fixture = Fixture::new();
    lock(&fixture.0.faults).delay = true;
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    handle.set_read_ahead(sample(300.0, false));
    assert_eq!(
        drive(read(&handle, 0, fixture.0.bytes.len() as u64 - 1))
            .await
            .unwrap(),
        fixture.0.bytes
    );
    assert_eq!(fixture.0.peak.load(Ordering::SeqCst), 1);
    fixture.0.peak.store(0, Ordering::SeqCst);
    lock(&fixture.0.faults).gather = 3;
    let handle = drive(proxy.create_session(Fixture::source()))
        .await
        .unwrap();
    handle.set_read_ahead(sample(2.0, true));
    demand(&handle, 3);
    assert_eq!(
        drive(read(&handle, 0, fixture.0.bytes.len() as u64 - 1))
            .await
            .unwrap(),
        fixture.0.bytes
    );
    assert!((3..=4).contains(&fixture.0.peak.load(Ordering::SeqCst)));
    drive(proxy.close()).await;
}
#[tokio::test(start_paused = true)]
async fn streams_the_first_bytes_before_a_range_completes_and_resumes_a_dropped_range() {
    let fixture = Fixture::new();
    {
        let mut faults = lock(&fixture.0.faults);
        faults.slow = true;
        faults.drop_range = true;
    }
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    let start = tokio::time::Instant::now();
    drive(handle.session.prepare()).await.unwrap();
    let mut reader = handle.session.add_reader(0).unwrap();
    let end = fixture.0.bytes.len() as u64 - 1;
    let first = drive(reader.read(end)).await.unwrap().unwrap();
    assert!(!first.is_empty());
    assert!(start.elapsed() < Duration::from_millis(300));
    let mut bytes = first.to_vec();
    while let Some(part) = drive(reader.read(end)).await.unwrap() {
        bytes.extend_from_slice(&part);
    }
    assert_eq!(Bytes::from(bytes), fixture.0.bytes);
    assert!(fixture.ranges().contains(&format!(
        "bytes={}-{}",
        CHUNK_BYTES + 1_000_000,
        2 * CHUNK_BYTES - 1
    )));
    drop(reader);
    drive(proxy.close()).await;
}
#[tokio::test(start_paused = true)]
async fn warms_the_opening_and_tail_and_reuses_both_when_playback_opens_the_same_source() {
    let fixture = Fixture::new();
    let (_dir, mut proxy, old) = drive(setup(&fixture)).await;
    drive(old.close()).await;
    assert_eq!(
        drive(proxy.warm(Fixture::source())).await.unwrap(),
        MediaWarmResult {
            ready: true,
            error: None,
            unreachable: false
        }
    );
    until(|| fixture.ranges().len() >= 4).await;
    let mut warmed = fixture.ranges();
    warmed.sort();
    assert_eq!(
        warmed,
        [
            "bytes=0-2097151",
            "bytes=2097152-4194303",
            "bytes=4194304-6291455",
            &format!("bytes=8388608-{}", fixture.0.bytes.len() - 1)
        ]
    );
    let handle = drive(proxy.create_session(Fixture::source()))
        .await
        .unwrap();
    assert_eq!(
        drive(read(&handle, 0, 6_291_455)).await.unwrap(),
        fixture.0.bytes.slice(..6_291_456)
    );
    assert_eq!(
        drive(read(&handle, 8_388_608, fixture.0.bytes.len() as u64 - 1))
            .await
            .unwrap(),
        fixture.0.bytes.slice(8_388_608..)
    );
    for range in warmed {
        assert_eq!(
            fixture
                .ranges()
                .iter()
                .filter(|value| **value == range)
                .count(),
            1
        );
    }
    drive(proxy.close()).await;
}
#[tokio::test(start_paused = true)]
async fn cancels_an_unfinished_tail_warm_up_without_retrying_it() {
    let fixture = Fixture::new();
    lock(&fixture.0.faults).pending_tail = true;
    let (_dir, mut proxy, _) = drive(setup(&fixture)).await;
    assert!(drive(proxy.warm(Fixture::source())).await.unwrap().ready);
    until(|| {
        fixture
            .ranges()
            .iter()
            .any(|range| range.starts_with("bytes=8388608-"))
    })
    .await;
    drive(proxy.close()).await;
    assert_eq!(fixture.0.open.load(Ordering::SeqCst), 0);
    tokio::time::advance(Duration::from_millis(50)).await;
    assert_eq!(
        fixture
            .ranges()
            .iter()
            .filter(|range| range.starts_with("bytes=8388608-"))
            .count(),
        1
    );
}
#[tokio::test(start_paused = true)]
async fn cancels_a_queued_tail_warm_up_within_the_connection_cap() {
    let fixture = Fixture::new();
    lock(&fixture.0.faults).pending_all = true;
    let (_dir, mut proxy, _) = drive(setup(&fixture)).await;
    assert!(drive(proxy.warm(Fixture::source())).await.unwrap().ready);
    // One connection: the probe's unfinished response holds it, and chunks 1 and 2 and
    // the tail wait their turn.
    until(|| fixture.ranges().len() == 1).await;
    assert!(
        !fixture
            .ranges()
            .iter()
            .any(|range| range.starts_with("bytes=8388608-"))
    );
    drive(proxy.close()).await;
    tokio::time::advance(Duration::from_millis(50)).await;
    assert_eq!(fixture.ranges().len(), 1, "{:?}", fixture.ranges());
}
/// The probe's response is an open connection from the moment it arrives, so it takes the only
/// slot before anything else can, however long its chunk's own disk check takes.
#[tokio::test(start_paused = true)]
async fn the_probes_response_holds_its_connection_slot_at_once() {
    let fixture = Fixture::new();
    lock(&fixture.0.faults).pending_all = true;
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    assert!(drive(handle.session.prepare()).await.is_ok());
    assert_eq!(lock(&handle.session.state).active, 1);
    drive(proxy.close()).await;
    assert_eq!(lock(&handle.session.state).active, 0);
}
#[tokio::test(start_paused = true)]
async fn reuses_an_in_progress_range_across_a_brief_gap_between_player_reads() {
    let fixture = Fixture::new();
    lock(&fixture.0.faults).slow = true;
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    assert_eq!(
        drive(read(&handle, 0, 65535)).await.unwrap(),
        fixture.0.bytes.slice(..65536)
    );
    tokio::time::advance(Duration::from_millis(25)).await;
    assert_eq!(
        drive(read(&handle, 65536, 131071)).await.unwrap(),
        fixture.0.bytes.slice(65536..131072)
    );
    assert_eq!(fixture.0.opening.load(Ordering::SeqCst), 1);
    drive(proxy.close()).await;
}
#[tokio::test(start_paused = true)]
async fn remembers_a_source_whose_server_refuses_connections_and_fails_fast() {
    let fixture = Fixture::new();
    lock(&fixture.0.faults).failed = true;
    let (_dir, mut proxy, _handle) = drive(setup(&fixture)).await;
    let result = drive(proxy.warm(Fixture::source())).await.unwrap();
    assert!(!result.ready);
    assert!(result.unreachable);
    assert!(result.error.is_some());
    let started = tokio::time::Instant::now();
    assert!(
        drive(proxy.warm(Fixture::source()))
            .await
            .unwrap()
            .unreachable
    );
    let handle = drive(proxy.create_session(Fixture::source()))
        .await
        .unwrap();
    assert_eq!(
        drive_real(reqwest::get(&handle.url))
            .await
            .unwrap()
            .status(),
        502
    );
    assert!(started.elapsed() < Duration::from_millis(500));
    assert!(handle.stats().unreachable);
    assert!(handle.stats().error.is_some());
    drive(proxy.close()).await;
}
#[tokio::test(start_paused = true)]
async fn passes_through_sources_that_do_not_support_range_requests() {
    let fixture = Fixture::new();
    lock(&fixture.0.faults).ranged = false;
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    let response = drive_real(reqwest::get(&handle.url)).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(drive_real(response.bytes()).await.unwrap(), fixture.0.bytes);
    assert_eq!(handle.stats().size_bytes, None);
    drive(proxy.close()).await;
}
#[tokio::test(start_paused = true)]
async fn rejects_unknown_and_replaced_sessions() {
    let fixture = Fixture::new();
    let (_dir, mut proxy, first) = drive(setup(&fixture)).await;
    drive(proxy.create_session(Fixture::source()))
        .await
        .unwrap();
    assert_eq!(
        drive_real(reqwest::get(&first.url)).await.unwrap().status(),
        404
    );
    let unknown = format!(
        "{}/{}",
        first.url.rsplit_once('/').unwrap().0,
        "0".repeat(32)
    );
    assert_eq!(
        drive_real(reqwest::get(unknown)).await.unwrap().status(),
        404
    );
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn range_demand_tracks_focus_and_collapses_a_burst_of_throttles() {
    let fixture = Fixture::new();
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    assert_eq!(handle.stats().parallel, 1);
    demand(&handle, 4);
    assert_eq!(handle.stats().parallel, 4);
    handle.set_background(true);
    assert_eq!(handle.stats().parallel, 2);
    assert_eq!(
        drive(read(&handle, 0, CHUNK_BYTES * 2 - 1)).await.unwrap(),
        fixture.0.bytes.slice(..(CHUNK_BYTES * 2) as usize)
    );
    assert!(fixture.0.peak.load(Ordering::SeqCst) <= 2);
    handle.set_background(false);
    assert_eq!(handle.stats().parallel, 4);
    handle.session.throttle(None);
    handle.session.throttle(Some("10"));
    handle.session.throttle(None);
    assert_eq!(handle.stats().parallel, 3);
    let now = tokio::time::Instant::now();
    handle.session.cooldown().await.unwrap();
    assert!(now.elapsed() >= Duration::from_secs(10));
    tokio::time::advance(Duration::from_secs(61)).await;
    handle.set_read_ahead(sample(4.0, true));
    demand(&handle, 4);
    assert_eq!(handle.stats().parallel, 4);
    let mut paused = sample(25.0, false);
    paused.paused = true;
    handle.set_read_ahead(paused);
    assert_eq!(handle.stats().parallel, 1);
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn adaptive_read_ahead_limits_speculation_and_samples_only_current_burst() {
    let fixture = Fixture::new();
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    handle.set_read_ahead(sample(35.0, false));
    assert_eq!(handle.stats().parallel, 1);
    assert_eq!(lock(&handle.session.state).window, 3);
    // With the bitrate known, plenty in the player is when three minutes are fetched.
    let mut input = sample(35.0, false);
    input.source_mbps = Some(8.0);
    handle.set_read_ahead(input);
    assert_eq!(lock(&handle.session.state).window, 86);
    let mut input = sample(10.0, false);
    input.source_mbps = Some(8.0);
    handle.set_read_ahead(input);
    // A short buffer reads far ahead, still on one connection until measurement asks for more.
    assert_eq!(lock(&handle.session.state).window, 29);
    assert_eq!(handle.stats().parallel, 1);
    for bytes in [1_000_000, 2_000_000] {
        lock(&handle.session.state).start_transfer();
        assert_eq!(handle.stats().download_mbps, None);
        tokio::time::advance(Duration::from_secs(1)).await;
        lock(&handle.session.state)
            .samples
            .push_back((tokio::time::Instant::now(), bytes));
        assert_eq!(
            handle.stats().download_mbps,
            Some(bytes as f64 * 8.0 / 1_000_000.0)
        );
        lock(&handle.session.state).active -= 1;
        assert_eq!(handle.stats().download_mbps, None);
        tokio::time::advance(Duration::from_secs(2)).await;
    }
    drive(proxy.close()).await;
}
#[tokio::test(start_paused = true)]
async fn read_ahead_comes_back_after_the_cache_refused_a_chunk() {
    let fixture = Fixture::new();
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    lock(&handle.session.state).pause_prefetch();
    assert!(!lock(&handle.session.state).prefetching());
    tokio::time::advance(session::PREFETCH_RETRY - Duration::from_millis(1)).await;
    assert!(!lock(&handle.session.state).prefetching());
    tokio::time::advance(Duration::from_millis(1)).await;
    assert!(lock(&handle.session.state).prefetching());
    drive(proxy.close()).await;
}
