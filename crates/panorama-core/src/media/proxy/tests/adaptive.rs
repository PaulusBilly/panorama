//! The adaptive transfer: sequential multi-chunk requests, bursts, idling and resumption.
use super::*;
use crate::media::policy::BufferingSample;

async fn adaptive(fixture: &Fixture) -> (tempfile::TempDir, MediaProxy, SessionHandle) {
    let dir = tempfile::tempdir().unwrap();
    let mut options = ProxyOptions::default().with_transfer(HttpTransfer::Adaptive);
    options.cache.directory = dir.path().to_owned();
    options.cache.reserve_free_bytes = 0;
    let mut proxy = MediaProxy::with_fetch(options, Arc::new(fixture.clone()), None)
        .await
        .unwrap();
    let handle = proxy.create_session(Fixture::source()).await.unwrap();
    (dir, proxy, handle)
}

fn ranges(fixture: &Fixture) -> Vec<(u64, u64)> {
    fixture
        .ranges()
        .iter()
        .filter_map(|range| {
            let (start, end) = range.strip_prefix("bytes=")?.split_once('-')?;
            Some((start.parse().ok()?, end.parse().ok()?))
        })
        .collect()
}

fn buffered(seconds: f64) -> BufferingSample {
    BufferingSample {
        source_mbps: Some(8.0),
        ..sample(seconds, false)
    }
}

#[test]
fn adaptive_options_keep_measured_buffering_separate_and_hold_less_in_memory() {
    let chunked = ProxyOptions::default();
    assert_eq!(chunked.transfer, HttpTransfer::Chunked);
    let adaptive = chunked.clone().with_transfer(HttpTransfer::Adaptive);
    assert_eq!(adaptive.adaptive, chunked.adaptive);
    assert_eq!(adaptive.cache.max_memory_bytes, ADAPTIVE_MEMORY_BYTES);
    assert_eq!(
        chunked.clone().with_transfer(HttpTransfer::Chunked),
        chunked
    );
}

#[tokio::test(start_paused = true)]
async fn serves_exact_ranges_from_fewer_longer_requests() {
    let fixture = Fixture::new();
    let (_dir, mut proxy, handle) = drive(adaptive(&fixture)).await;
    assert_eq!(handle.stats().transfer, HttpTransfer::Adaptive);
    let size = fixture.0.bytes.len() as u64;
    assert_eq!(
        drive(read(&handle, 0, size - 1)).await.unwrap(),
        fixture.0.bytes
    );
    assert_eq!(
        drive(read(&handle, 4_194_000, 6_300_000)).await.unwrap(),
        fixture.0.bytes.slice(4_194_000..=6_300_000)
    );
    let ranges = ranges(&fixture);
    // The probe, then requests spanning several chunks; never one per chunk.
    assert_eq!(ranges[0], (0, CHUNK_BYTES - 1));
    assert!(
        ranges.len() < size.div_ceil(CHUNK_BYTES) as usize,
        "{ranges:?}"
    );
    assert!(
        ranges
            .iter()
            .any(|(start, end)| end - start + 1 > CHUNK_BYTES)
    );
    // Every request starts on a chunk boundary and ends on one or at the end.
    for (start, end) in &ranges {
        assert_eq!(start % CHUNK_BYTES, 0, "{ranges:?}");
        assert!(
            (end + 1) % CHUNK_BYTES == 0 || *end == size - 1,
            "{ranges:?}"
        );
    }
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_dropped_request_resumes_from_the_first_missing_byte_with_its_validator() {
    let fixture = Fixture::new();
    lock(&fixture.0.faults).drop_range = true;
    let (_dir, mut proxy, handle) = drive(adaptive(&fixture)).await;
    let size = fixture.0.bytes.len() as u64;
    assert_eq!(
        drive(read(&handle, 0, size - 1)).await.unwrap(),
        fixture.0.bytes
    );
    let ranges = ranges(&fixture);
    let dropped = ranges
        .iter()
        .find(|(start, _)| *start == CHUNK_BYTES)
        .copied()
        .unwrap();
    assert!(
        ranges.contains(&(CHUNK_BYTES + 1_000_000, dropped.1)),
        "{ranges:?}"
    );
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_seek_cancels_requests_no_reader_will_reach() {
    let fixture = Fixture::new();
    lock(&fixture.0.faults).pending_all = true;
    let (_dir, mut proxy, handle) = drive(adaptive(&fixture)).await;
    drive(handle.session.prepare()).await.unwrap();
    let opening = handle.session.add_reader(0).unwrap();
    handle.session.schedule();
    // The probe and the opening burst's single request.
    until(|| fixture.0.open.load(Ordering::SeqCst) >= 2).await;
    let before = ranges(&fixture);
    assert!(
        before.iter().any(|(start, _)| *start == CHUNK_BYTES),
        "{before:?}"
    );
    // The player seeks to the last chunk, then closes its first connection.
    let _seek = handle.session.add_reader(4 * CHUNK_BYTES).unwrap();
    drop(opening);
    until(|| {
        lock(&handle.session.state)
            .chunks
            .keys()
            .all(|index| *index + 1 >= 4)
    })
    .await;
    until(|| fixture.0.open.load(Ordering::SeqCst) <= 2).await;
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn holds_the_reader_while_the_player_is_buffered_and_refills_when_low() {
    let fixture = Fixture::sized(24 * CHUNK_BYTES as usize + 123);
    let (_dir, mut proxy, handle) = drive(adaptive(&fixture)).await;
    let size = fixture.0.bytes.len() as u64;
    drive(handle.session.prepare()).await.unwrap();
    let mut reader = handle.session.add_reader(0).unwrap();
    // A player sample from after the open: playing with 30 s ahead, so no burst.
    tokio::time::advance(Duration::from_millis(300)).await;
    handle.set_read_ahead(buffered(30.0));
    let mut bytes = Vec::new();
    while (bytes.len() as u64) < CHUNK_BYTES {
        bytes.extend_from_slice(&drive(reader.read(size - 1)).await.unwrap().unwrap());
    }
    // At the goal nothing beyond the probe is requested and the reader waits.
    let held = tokio::time::timeout(Duration::from_millis(1000), reader.read(size - 1)).await;
    assert!(held.is_err(), "the reader was held");
    assert_eq!(ranges(&fixture), [(0, CHUNK_BYTES - 1)]);
    // Below the low mark one request refills to the goal: 7 s at 1 MB/s is four chunks.
    handle.set_read_ahead(buffered(5.0));
    while (bytes.len() as u64) < 2 * CHUNK_BYTES {
        bytes.extend_from_slice(&drive(reader.read(size - 1)).await.unwrap().unwrap());
    }
    assert_eq!(ranges(&fixture)[1], (CHUNK_BYTES, 5 * CHUNK_BYTES - 1));
    assert_eq!(&bytes[..], &fixture.0.bytes[..bytes.len()]);
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_stale_player_sample_does_not_hold_the_reader() {
    let fixture = Fixture::new();
    let (_dir, mut proxy, handle) = drive(adaptive(&fixture)).await;
    drive(handle.session.prepare()).await.unwrap();
    let mut reader = handle.session.add_reader(0).unwrap();
    tokio::time::advance(Duration::from_millis(300)).await;
    handle.set_read_ahead(buffered(30.0));
    tokio::time::advance(Duration::from_secs(3)).await;
    let size = fixture.0.bytes.len() as u64;
    let mut bytes = Vec::new();
    while let Some(part) = drive(reader.read(size - 1)).await.unwrap() {
        bytes.extend_from_slice(&part);
    }
    assert_eq!(Bytes::from(bytes), fixture.0.bytes);
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_reopen_where_a_reader_stopped_refills_the_players_cache_without_a_burst() {
    let fixture = Fixture::sized(24 * CHUNK_BYTES as usize + 123);
    let (_dir, mut proxy, handle) = drive(adaptive(&fixture)).await;
    let size = fixture.0.bytes.len() as u64;
    drive(handle.session.prepare()).await.unwrap();
    // The player reads two chunks, seeks far ahead, then comes back to the end of
    // what it read: its own cache covers the rest.
    {
        let mut first = handle.session.add_reader(0).unwrap();
        let mut read = 0;
        while read < 2 * CHUNK_BYTES {
            read += drive(first.read(size - 1)).await.unwrap().unwrap().len() as u64;
        }
    }
    let far = handle.session.add_reader(20 * CHUNK_BYTES).unwrap();
    handle.session.schedule();
    until(|| {
        ranges(&fixture)
            .iter()
            .any(|(start, _)| *start == 20 * CHUNK_BYTES)
    })
    .await;
    drop(far);
    let before = ranges(&fixture).len();
    let mut back = handle.session.add_reader(2 * CHUNK_BYTES).unwrap();
    handle.session.schedule();
    tokio::time::advance(Duration::from_millis(300)).await;
    handle.set_read_ahead(buffered(30.0));
    // It reads what the proxy already holds, then waits without a new request.
    while tokio::time::timeout(Duration::from_millis(500), back.read(size - 1))
        .await
        .is_ok()
    {}
    assert_eq!(ranges(&fixture).len(), before, "{:?}", ranges(&fixture));
    drive(proxy.close()).await;
}
