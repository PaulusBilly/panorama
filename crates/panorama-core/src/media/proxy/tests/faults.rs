//! The controlled failures of the streaming roadmap, on a simulated clock: the same cut, the
//! same bytes and the same waits on every run.
use super::*;
use crate::media::fetch::{FetchRequest, FetchResponse, MediaFetch};
use futures::{StreamExt, future::BoxFuture};
use std::sync::atomic::{AtomicU64, AtomicUsize};
use tokio::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    /// Open transfers are reset and new connections are refused.
    Reset,
    /// Nothing is refused and nothing arrives.
    Silence,
    /// Open transfers are reset and every request is answered with this status.
    Busy(u16, &'static str),
}

/// A server that fails once, for `lasting`, after it has sent `after` bytes of media.
struct Origin {
    fixture: Fixture,
    fault: Fault,
    after: u64,
    lasting: Duration,
    sent: AtomicU64,
    refused: AtomicUsize,
    began: Mutex<Option<Instant>>,
    /// When each request arrived.
    requests: Mutex<Vec<Instant>>,
}

impl Origin {
    fn down_until(&self) -> Option<Instant> {
        lock(&self.began)
            .map(|began| began + self.lasting)
            .filter(|until| Instant::now() < *until)
    }

    /// Requests that arrived while the server was down.
    fn asked_while_down(&self) -> Vec<Duration> {
        let began = lock(&self.began).expect("the fault never began");
        lock(&self.requests)
            .iter()
            .filter(|at| **at > began && **at < began + self.lasting)
            .map(|at| *at - began)
            .collect()
    }
}

#[derive(Clone)]
struct Faulty(Arc<Origin>);

impl MediaFetch for Faulty {
    fn fetch(
        &self,
        source: MediaSource,
        request: FetchRequest,
    ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
        let origin = self.0.clone();
        Box::pin(async move {
            lock(&origin.requests).push(Instant::now());
            let down = origin.down_until();
            if let Some(until) = down {
                match origin.fault {
                    Fault::Reset => return Err(MediaError::Transport),
                    Fault::Silence => tokio::time::sleep_until(until).await,
                    Fault::Busy(..) => {}
                }
            }
            let mut response = origin.fixture.fetch(source, request).await?;
            if let (Some(_), Fault::Busy(status, wait)) = (down, origin.fault) {
                origin.refused.fetch_add(1, Ordering::SeqCst);
                response.status = status;
                response
                    .headers
                    .insert("retry-after", wait.parse().unwrap());
                response.body = Box::pin(futures::stream::empty());
                return Ok(response);
            }
            response.body = Box::pin(response.body.then(move |part| {
                let origin = origin.clone();
                async move {
                    let part = part?;
                    let sent = origin.sent.fetch_add(part.len() as u64, Ordering::SeqCst);
                    if sent >= origin.after {
                        lock(&origin.began).get_or_insert_with(Instant::now);
                    }
                    if let Some(until) = origin.down_until() {
                        if origin.fault == Fault::Silence {
                            tokio::time::sleep_until(until).await;
                        } else {
                            origin.sent.fetch_sub(part.len() as u64, Ordering::SeqCst);
                            return Err(MediaError::Transport);
                        }
                    }
                    Ok(part)
                }
            }));
            Ok(response)
        })
    }
}

async fn faulty(
    transfer: HttpTransfer,
    fault: Fault,
    lasting: u64,
) -> (tempfile::TempDir, MediaProxy, SessionHandle, Arc<Origin>) {
    let origin = Arc::new(Origin {
        fixture: Fixture::new(),
        fault,
        after: 3 * 1_048_576,
        lasting: Duration::from_secs(lasting),
        sent: AtomicU64::new(0),
        refused: AtomicUsize::new(0),
        began: Mutex::new(None),
        requests: Mutex::default(),
    });
    let dir = tempfile::tempdir().unwrap();
    let mut options = ProxyOptions::default().with_transfer(transfer);
    options.cache.directory = dir.path().to_owned();
    options.cache.reserve_free_bytes = 0;
    let mut proxy = MediaProxy::with_fetch(options, Arc::new(Faulty(origin.clone())), None)
        .await
        .unwrap();
    let handle = proxy.create_session(Fixture::source()).await.unwrap();
    (dir, proxy, handle, origin)
}

async fn whole(handle: &SessionHandle, origin: &Origin) -> Result<Bytes, MediaError> {
    read(handle, 0, origin.fixture.0.bytes.len() as u64 - 1).await
}

#[tokio::test(start_paused = true)]
async fn playback_survives_a_reset_and_outages_of_5_and_15_seconds() {
    for transfer in [HttpTransfer::Chunked, HttpTransfer::Adaptive] {
        for fault in [Fault::Reset, Fault::Silence] {
            for lasting in [0, 5, 15] {
                let case = format!("{transfer:?} {fault:?} {lasting}s");
                let (_dir, mut proxy, handle, origin) =
                    drive(faulty(transfer, fault, lasting)).await;
                let started = Instant::now();
                let bytes = drive(whole(&handle, &origin)).await;
                let size = origin.fixture.0.bytes.len() as u64;
                assert_eq!(bytes.as_ref(), Ok(&origin.fixture.0.bytes), "{case}");
                assert!(
                    started.elapsed() <= Duration::from_secs(lasting + 30),
                    "{case}: {:?}",
                    started.elapsed()
                );
                let asked = origin.asked_while_down().len();
                assert!(asked <= 7 * 4, "{case}: {asked} requests while down");
                // Bytes already received are kept, so little is sent twice.
                let sent = origin.sent.load(Ordering::SeqCst);
                assert!(sent <= size + size / 2, "{case}: sent {sent} of {size}");
                assert_eq!(handle.stats().error, None, "{case}");
                drive(proxy.close()).await;
            }
        }
    }
}

/// A host that stops taking connections from a client that opened too many at once: seen for
/// about 75 s mid-film. Waiting it out with one connection keeps the film going.
#[tokio::test(start_paused = true)]
async fn a_host_refusing_connections_for_75_seconds_is_waited_out_with_one_connection() {
    for transfer in [HttpTransfer::Chunked, HttpTransfer::Adaptive] {
        let (_dir, mut proxy, handle, origin) = drive(faulty(transfer, Fault::Reset, 75)).await;
        let bytes = drive(whole(&handle, &origin)).await;
        assert!(
            bytes.as_ref().is_ok_and(|b| b == &origin.fixture.0.bytes),
            "{transfer:?}: {:?}",
            bytes.err()
        );
        assert_eq!(handle.stats().error, None, "{transfer:?}");
        // Backing off, not hammering: a handful of tries across the whole outage.
        let asked = origin.asked_while_down();
        assert!(asked.len() <= 12, "{transfer:?}: {asked:?}");
        drive(proxy.close()).await;
    }
}

/// Past the point where a transfer used to give up (about two minutes) the film stays open,
/// asks at a capped pace, and goes on when the host returns.
#[tokio::test(start_paused = true)]
async fn an_outage_longer_than_the_old_retry_limit_is_waited_out() {
    for transfer in [HttpTransfer::Chunked, HttpTransfer::Adaptive] {
        let (_dir, mut proxy, handle, origin) = drive(faulty(transfer, Fault::Reset, 170)).await;
        // The film is playing when the outage starts.
        handle.played();
        let (bytes, _) = finish(whole(&handle, &origin), Duration::from_secs(400)).await;
        assert_eq!(bytes.as_ref(), Ok(&origin.fixture.0.bytes), "{transfer:?}");
        assert_eq!(handle.stats().error, None, "{transfer:?}");
        assert!(!handle.stats().reconnecting, "{transfer:?}");
        let asked = origin.asked_while_down();
        assert!(asked.len() <= 16, "{transfer:?}: {asked:?}");
        // Still asking after the old limit, though never in a tight loop.
        assert!(
            *asked.last().unwrap() > Duration::from_secs(120),
            "{transfer:?}: {asked:?}"
        );
        drive(proxy.close()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_busy_server_is_left_alone_for_as_long_as_it_asks() {
    for transfer in [HttpTransfer::Chunked, HttpTransfer::Adaptive] {
        for status in [429, 503] {
            let case = format!("{transfer:?} {status}");
            let (_dir, mut proxy, handle, origin) =
                drive(faulty(transfer, Fault::Busy(status, "20"), 20)).await;
            let bytes = drive(whole(&handle, &origin)).await;
            assert_eq!(bytes.as_ref(), Ok(&origin.fixture.0.bytes), "{case}");
            let refused = origin.refused.load(Ordering::SeqCst);
            assert!((1..=4).contains(&refused), "{case}: {refused} refused");
            // One request finds out the server is busy (on one connection, the cut
            // transfer's retry); nobody asks again until the server said to.
            let asked = origin.asked_while_down();
            assert!(asked.len() <= 1, "{case}: {asked:?}");
            assert!(
                asked.iter().all(|at| *at < Duration::from_secs(2)),
                "{case}: {asked:?}"
            );
            let (sent, size) = (
                origin.sent.load(Ordering::SeqCst),
                origin.fixture.0.bytes.len() as u64,
            );
            assert!(sent <= size + size / 2, "{case}: sent {sent} of {size}");
            drive(proxy.close()).await;
        }
    }
}

/// 64 KiB takes 5.24 ms at 100 Mbps and ten times that at 10.
#[tokio::test(start_paused = true)]
async fn a_drop_from_100_to_10_mbps_is_measured_within_seconds() {
    let fixture = Fixture::sized(64 * 1_048_576);
    lock(&fixture.0.faults).part_time = Duration::from_micros(5_243);
    let (_dir, mut proxy, handle) = setup(&fixture, true).await;
    handle.set_read_ahead(sample(2.0, true));
    let reading = tokio::spawn({
        let session = handle.session.clone();
        async move {
            session.prepare().await.unwrap();
            let mut reader = session.add_reader(0).unwrap();
            while let Ok(Some(_)) = reader.read(64 * 1_048_576 - 1).await {}
        }
    });
    tokio::time::sleep(Duration::from_secs(2)).await;
    let fast = handle.stats().download_mbps.unwrap();
    lock(&fixture.0.faults).part_time = Duration::from_micros(52_430);
    tokio::time::sleep(Duration::from_secs(20)).await;
    let slow = handle.stats().download_mbps.unwrap();
    assert!(fast > 50.0, "{fast}");
    assert!(slow < 20.0, "{slow}");
    assert_eq!(handle.stats().error, None, "slow is not a failure");
    reading.abort();
    proxy.close().await;
}
