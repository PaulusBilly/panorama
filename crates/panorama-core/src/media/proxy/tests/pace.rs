//! Pacing over a whole session: how much is read, and how soon full speed returns.
use super::*;
use crate::media::policy::BufferingSample;
use std::sync::{Arc, atomic::AtomicU64};
use tokio::time::Instant;

const MIB: u64 = 1_048_576;

async fn session(
    fixture: &Fixture,
    transfer: HttpTransfer,
    paced: bool,
) -> (tempfile::TempDir, MediaProxy, SessionHandle) {
    let dir = tempfile::tempdir().unwrap();
    let mut options = ProxyOptions::default().with_transfer(transfer);
    options.cache.directory = dir.path().to_owned();
    options.cache.reserve_free_bytes = 0;
    options.paced = paced;
    // Twelve megabytes a second on each connection.
    lock(&fixture.0.faults).part_time = Duration::from_millis(5);
    let mut proxy = MediaProxy::with_fetch(options, Arc::new(fixture.clone()), None)
        .await
        .unwrap();
    let handle = proxy.create_session(Fixture::source()).await.unwrap();
    (dir, proxy, handle)
}

/// An 8 Mbps film, one megabyte a second.
fn playing(seconds: f64, buffering: bool) -> BufferingSample {
    BufferingSample {
        source_mbps: Some(8.0),
        ..sample(seconds, buffering)
    }
}

/// Reads on from `start`, counting into the returned total.
fn reader(handle: &SessionHandle, start: u64) -> (Arc<AtomicU64>, tokio::task::JoinHandle<()>) {
    let total = Arc::new(AtomicU64::new(0));
    let (session, counted) = (handle.session.clone(), total.clone());
    let task = tokio::spawn(async move {
        session.prepare().await.unwrap();
        let mut reader = session.add_reader(start).unwrap();
        while let Some(part) = reader.read(u64::MAX / 2).await.unwrap() {
            counted.fetch_add(part.len() as u64, Ordering::SeqCst);
        }
    });
    (total, task)
}

/// Plays `seconds` with one report every half second.
async fn play(handle: &SessionHandle, seconds: f64, report: BufferingSample) {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        handle.set_read_ahead(report.clone());
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// How long until `total` passes `target`.
async fn reaches(total: &AtomicU64, target: u64) -> Duration {
    let at = Instant::now();
    while total.load(Ordering::SeqCst) < target {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    at.elapsed()
}

#[tokio::test(start_paused = true)]
async fn a_healthy_buffer_paces_and_a_low_one_or_a_seek_lifts_it() {
    for (transfer, healthy) in [
        (HttpTransfer::Chunked, 40.0),
        (HttpTransfer::Adaptive, 10.5),
    ] {
        let fixture = Fixture::sized(96 * MIB as usize);
        let (_dir, mut proxy, handle) = session(&fixture, transfer, true).await;
        let (total, task) = reader(&handle, 0);
        play(&handle, 1.0, playing(healthy, false)).await;
        let before = total.load(Ordering::SeqCst);
        play(&handle, 8.0, playing(healthy, false)).await;
        let read = total.load(Ordering::SeqCst) - before;
        // 12 MB at one and a half times the film's rate, whole chunks either side.
        assert!(read <= 16 * MIB, "{transfer:?} read {read}");
        assert!(read >= 8 * MIB, "{transfer:?} read {read}");

        // A seek reads on at once, before any new report.
        let (sought, seek) = reader(&handle, 60 * MIB);
        let took = reaches(&sought, 4 * MIB).await;
        assert!(took < Duration::from_secs(1), "{transfer:?} {took:?}");
        seek.abort();
        let _ = seek.await;

        // So does a buffer running low.
        play(&handle, 3.0, playing(healthy, false)).await;
        let before = total.load(Ordering::SeqCst);
        handle.set_read_ahead(playing(1.0, true));
        let took = reaches(&total, before + 8 * MIB).await;
        assert!(took < Duration::from_secs(1), "{transfer:?} {took:?}");
        task.abort();
        proxy.close().await;
    }
}

/// Plays an 8 Mbps film for `seconds` as mpv does, holding up to 40 s of it, and returns how
/// long it had nothing to show. `total` and `played` are bytes.
async fn watch(handle: &SessionHandle, total: &AtomicU64, played: &AtomicU64, seconds: u64) -> f64 {
    let mut stalled = 0.0;
    for tick in 0..seconds * 10 {
        let ahead = total.load(Ordering::SeqCst) - played.load(Ordering::SeqCst);
        if tick % 5 == 0 {
            handle.set_read_ahead(BufferingSample {
                now_ms: handle.session.created_at.elapsed().as_millis() as u64,
                ..playing(ahead as f64 / 1e6, ahead < 100_000)
            });
        }
        if ahead < 100_000 {
            stalled += 0.1;
        } else {
            played.fetch_add(100_000, Ordering::SeqCst);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    stalled
}

/// Reads the film into a 40 s player buffer.
fn player(handle: &SessionHandle) -> (Arc<AtomicU64>, Arc<AtomicU64>) {
    let (total, played) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let (session, read, at) = (handle.session.clone(), total.clone(), played.clone());
    tokio::spawn(async move {
        session.prepare().await.unwrap();
        let mut reader = session.add_reader(0).unwrap();
        while let Some(part) = reader.read(u64::MAX / 2).await.unwrap() {
            read.fetch_add(part.len() as u64, Ordering::SeqCst);
            while read.load(Ordering::SeqCst) > at.load(Ordering::SeqCst) + 40_000_000 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    });
    (total, played)
}

#[tokio::test(start_paused = true)]
async fn a_healthy_film_builds_minutes_on_disk_and_rides_out_an_outage() {
    let fixture = Fixture::sized(400 * MIB as usize);
    let (_dir, mut proxy, handle) = session(&fixture, HttpTransfer::Chunked, false).await;
    let (total, played) = player(&handle);
    handle.played();
    watch(&handle, &total, &played, 60).await;
    let held = handle.stats().held_bytes;
    assert!((170_000_000..190_000_000).contains(&held), "held {held}");
    assert_eq!(handle.stats().parallel, 1);

    // A long outage is asked about every 30 s, so that much must be left when it ends.
    lock(&fixture.0.faults).failed = true;
    let stalled = watch(&handle, &total, &played, 180).await;
    assert_eq!(stalled, 0.0);
    lock(&fixture.0.faults).failed = false;
    assert_eq!(watch(&handle, &total, &played, 60).await, 0.0);
    assert_eq!(fixture.0.peak.load(Ordering::SeqCst), 1);
    proxy.close().await;
}

/// Accepts every request and then says nothing, which only the stall watchdog notices.
#[tokio::test(start_paused = true)]
async fn a_healthy_film_rides_out_a_silent_host() {
    let fixture = Fixture::sized(400 * MIB as usize);
    let (_dir, mut proxy, handle) = session(&fixture, HttpTransfer::Chunked, false).await;
    let (total, played) = player(&handle);
    handle.played();
    watch(&handle, &total, &played, 60).await;
    lock(&fixture.0.faults).pending_all = true;
    assert_eq!(watch(&handle, &total, &played, 150).await, 0.0);
    lock(&fixture.0.faults).pending_all = false;
    assert_eq!(watch(&handle, &total, &played, 60).await, 0.0);
    assert!(fixture.0.peak.load(Ordering::SeqCst) <= 2);
    proxy.close().await;
}

/// The player holds 64 MiB, nine seconds of this film.
#[tokio::test(start_paused = true)]
async fn the_heaviest_film_still_becomes_comfortable() {
    let fixture = Fixture::sized(400 * MIB as usize);
    let (_dir, mut proxy, handle) = session(&fixture, HttpTransfer::Chunked, false).await;
    let session = handle.session.clone();
    session.prepare().await.unwrap();
    let _reader = session.add_reader(0).unwrap();
    let report = BufferingSample {
        source_mbps: Some(60.0),
        ..sample(9.0, false)
    };
    play(&handle, 60.0, report).await;
    // Forty-eight chunks, with the player's nine seconds, would stop at twenty-two.
    assert!(handle.stats().held_bytes > 48 * CHUNK_BYTES + 100 * MIB);
    proxy.close().await;
}

/// No report from the player says how much to hold, so the cache's room alone limits it.
#[tokio::test(start_paused = true)]
async fn a_silent_player_never_fetches_more_than_memory_holds() {
    let fixture = Fixture::sized(200 * MIB as usize);
    let dir = tempfile::tempdir().unwrap();
    let mut options = ProxyOptions::default();
    options.cache.directory = dir.path().to_owned();
    options.cache.reserve_free_bytes = u64::MAX;
    lock(&fixture.0.faults).part_time = Duration::from_millis(5);
    let mut proxy = MediaProxy::with_fetch(options, Arc::new(fixture.clone()), None)
        .await
        .unwrap();
    let handle = proxy.create_session(Fixture::source()).await.unwrap();
    let session = handle.session.clone();
    session.prepare().await.unwrap();
    // The first chunk finds the disk full.
    let mut reader = session.add_reader(0).unwrap();
    while reader.position < 8 * MIB {
        reader.read(u64::MAX / 2).await.unwrap();
    }
    tokio::time::sleep(Duration::from_secs(60)).await;
    let ranges = fixture.ranges();
    let once: std::collections::HashSet<_> = ranges.iter().collect();
    assert_eq!(once.len(), ranges.len(), "a chunk was fetched twice");
    proxy.close().await;
}

#[tokio::test(start_paused = true)]
async fn a_full_disk_keeps_the_read_ahead_within_memory() {
    let fixture = Fixture::sized(200 * MIB as usize);
    lock(&fixture.0.faults).part_time = Duration::from_millis(5);
    let dir = tempfile::tempdir().unwrap();
    let mut options = ProxyOptions::default();
    options.cache.directory = dir.path().to_owned();
    options.cache.reserve_free_bytes = u64::MAX;
    let memory = options.cache.max_memory_bytes;
    let mut proxy = MediaProxy::with_fetch(options, Arc::new(fixture.clone()), None)
        .await
        .unwrap();
    let handle = proxy.create_session(Fixture::source()).await.unwrap();
    let (total, played) = player(&handle);
    assert_eq!(watch(&handle, &total, &played, 100).await.round(), 0.0);
    let stats = handle.stats();
    assert!(!stats.on_disk);
    assert!(
        stats.held_bytes <= memory / 3 + CHUNK_BYTES,
        "{}",
        stats.held_bytes
    );
    let ranges = fixture.ranges();
    let once: std::collections::HashSet<_> = ranges.iter().collect();
    assert_eq!(once.len(), ranges.len(), "a chunk was fetched twice");
    proxy.close().await;
}

#[tokio::test(start_paused = true)]
async fn silence_from_the_player_and_the_switch_both_mean_full_speed() {
    let fixture = Fixture::sized(96 * MIB as usize);
    let (_dir, mut proxy, handle) = session(&fixture, HttpTransfer::Chunked, false).await;
    let (total, _task) = reader(&handle, 0);
    play(&handle, 2.0, playing(40.0, false)).await;
    assert!(total.load(Ordering::SeqCst) > 20 * MIB);
    proxy.close().await;

    let (_dir, mut proxy, handle) = session(&fixture, HttpTransfer::Chunked, true).await;
    let (total, _task) = reader(&handle, 0);
    play(&handle, 2.0, playing(40.0, false)).await;
    let before = total.load(Ordering::SeqCst);
    assert!(before < 16 * MIB, "read {before}");
    // No report for longer than one lasts.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let read = total.load(Ordering::SeqCst);
    assert!(read > before + 20 * MIB, "read {read} after {before}");
    proxy.close().await;
}

#[tokio::test(start_paused = true)]
async fn a_single_connection_budget_holds_in_both_transfers() {
    for transfer in [HttpTransfer::Chunked, HttpTransfer::Adaptive] {
        let fixture = Fixture::sized(24 * MIB as usize);
        lock(&fixture.0.faults).delay = true;
        let dir = tempfile::tempdir().unwrap();
        let mut options = ProxyOptions::default().with_transfer(transfer);
        options.cache.directory = dir.path().to_owned();
        options.cache.reserve_free_bytes = 0;
        options.connections = 1;
        let mut proxy = drive(MediaProxy::with_fetch(
            options,
            Arc::new(fixture.clone()),
            None,
        ))
        .await
        .unwrap();
        let handle = drive(proxy.create_session(Fixture::source()))
            .await
            .unwrap();
        let size = fixture.0.bytes.len() as u64;
        // The probe's response is the first chunk's, so it may overlap the next request.
        drive(read(&handle, 0, CHUNK_BYTES - 1)).await.unwrap();
        drive(until(|| fixture.0.open.load(Ordering::SeqCst) <= 1)).await;
        fixture.0.peak.store(0, Ordering::SeqCst);
        assert_eq!(
            drive(read(&handle, CHUNK_BYTES, size - 1)).await.unwrap(),
            fixture.0.bytes.slice(CHUNK_BYTES as usize..)
        );
        assert_eq!(handle.stats().parallel, 1);
        // An adaptive request that is all read stays open while its last chunk is stored.
        let finished = usize::from(transfer == HttpTransfer::Adaptive);
        assert!(fixture.0.peak.load(Ordering::SeqCst) <= 1 + finished);
        drive(proxy.close()).await;
    }
}
