//! Retry and integrity regressions.
use super::*;
use crate::media::fetch::{FetchRequest, FetchResponse, MediaFetch};
use futures::{StreamExt, future::BoxFuture};
use std::sync::atomic::{AtomicBool, AtomicUsize};

#[derive(Clone, Copy)]
enum Fault {
    Overlong,
    Permanent503,
    PendingEnd,
}
struct Failing {
    fixture: Fixture,
    fault: Fault,
    first: Arc<AtomicBool>,
    calls: Arc<AtomicUsize>,
}
impl MediaFetch for Failing {
    fn fetch(
        &self,
        source: MediaSource,
        request: FetchRequest,
    ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
        let (fixture, fault, first, calls) = (
            self.fixture.clone(),
            self.fault,
            self.first.clone(),
            self.calls.clone(),
        );
        Box::pin(async move {
            let opening = crate::media::range::header(&request.headers, "range")
                .is_some_and(|value| value.starts_with("bytes=0-"));
            let mut response = fixture.fetch(source, request).await?;
            if matches!(fault, Fault::Permanent503) && !opening {
                calls.fetch_add(1, Ordering::SeqCst);
                response.status = 503;
                response.body = Box::pin(futures::stream::empty());
            }
            if matches!(fault, Fault::Overlong) && first.swap(false, Ordering::SeqCst) {
                response.body = Box::pin(response.body.chain(futures::stream::once(async {
                    Ok(Bytes::from_static(b"overflow"))
                })));
            }
            if matches!(fault, Fault::PendingEnd) && first.swap(false, Ordering::SeqCst) {
                response.body = Box::pin(response.body.chain(futures::stream::pending()));
            }
            Ok(response)
        })
    }
}
async fn failing(
    fault: Fault,
) -> (
    tempfile::TempDir,
    MediaProxy,
    SessionHandle,
    Arc<AtomicUsize>,
) {
    let dir = tempfile::tempdir().unwrap();
    let fixture = Fixture::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut options = ProxyOptions::default();
    options.cache.directory = dir.path().to_owned();
    options.cache.reserve_free_bytes = 0;
    options.stall_timeout = Duration::from_millis(300);
    let fetch = Failing {
        fixture,
        fault,
        first: Arc::new(AtomicBool::new(true)),
        calls: calls.clone(),
    };
    let mut proxy = MediaProxy::with_fetch(options, Arc::new(fetch), None)
        .await
        .unwrap();
    let handle = proxy.create_session(Fixture::source()).await.unwrap();
    handle.set_read_ahead(sample(300.0, false));
    (dir, proxy, handle, calls)
}
#[tokio::test(start_paused = true)]
async fn a_playing_session_keeps_retrying_a_refusing_host_at_a_capped_pace() {
    let (_dir, mut proxy, handle, calls) = drive(failing(Fault::Permanent503)).await;
    drive(handle.session.prepare()).await.unwrap();
    let mut reader = handle.session.add_reader(0).unwrap();
    while drive(reader.read(CHUNK_BYTES - 1)).await.unwrap().is_some() {}
    handle.played();
    let next = reader.read(2 * CHUNK_BYTES - 1);
    tokio::pin!(next);
    for _ in 0..600 {
        assert!(futures::poll!(&mut next).is_pending());
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(Duration::from_secs(1)).await;
    }
    assert!(!handle.session.stopped());
    assert_eq!(handle.stats().error, None);
    assert!(handle.stats().reconnecting);
    // Seven tries, then one every 10 seconds or so while the reader is out of bytes.
    let asked = calls.load(Ordering::SeqCst);
    assert!((50..=75).contains(&asked), "{asked}");
    drive(proxy.close()).await;
}
#[tokio::test(start_paused = true)]
async fn overlong_range_fails_before_last_bytes_can_complete_playback() {
    let (_dir, mut proxy, handle, _) = drive(failing(Fault::Overlong)).await;
    assert_eq!(
        drive(read(&handle, 0, CHUNK_BYTES - 1)).await,
        Err(MediaError::Representation("Overlong media range"))
    );
    assert!(handle.stats().representation_changed);
    drive(proxy.close()).await;
}
#[tokio::test(start_paused = true)]
async fn complete_prefix_without_eof_holds_its_last_bytes_until_the_end_is_compared_again() {
    let (_dir, mut proxy, handle, _) = drive(failing(Fault::PendingEnd)).await;
    drive(handle.session.prepare()).await.unwrap();
    let mut reader = handle.session.add_reader(0).unwrap();
    for _ in 0..31 {
        assert_eq!(
            drive(reader.read(CHUNK_BYTES - 1))
                .await
                .unwrap()
                .unwrap()
                .len(),
            65536
        );
    }
    let mut rest = {
        let last = reader.read(CHUNK_BYTES - 1);
        tokio::pin!(last);
        assert!(futures::poll!(&mut last).is_pending());
        tokio::time::advance(Duration::from_secs(8)).await;
        drive(last).await.unwrap().unwrap().to_vec()
    };
    // The byte asked for again may come on its own.
    while let Some(part) = drive(reader.read(CHUNK_BYTES - 1)).await.unwrap() {
        rest.extend_from_slice(&part);
    }
    let end = CHUNK_BYTES as usize;
    assert_eq!(rest, Fixture::new().0.bytes[end - 65536..end]);
    assert!(lock(&handle.session.state).error.is_none());
    drop(reader);
    drive(proxy.close()).await;
}
#[test]
fn non_loopback_peers_and_absolute_form_requests_are_rejected() {
    let mut headers = http::HeaderMap::new();
    headers.insert("host", "127.0.0.1:1234".parse().unwrap());
    let uri = "/media/token".parse().unwrap();
    assert!(crate::loopback::authorized(
        &headers,
        &uri,
        "127.0.0.1:9999".parse().unwrap(),
        "127.0.0.1:1234"
    ));
    assert!(!crate::loopback::authorized(
        &headers,
        &uri,
        "192.0.2.1:9999".parse().unwrap(),
        "127.0.0.1:1234"
    ));
    assert!(!crate::loopback::authorized(
        &headers,
        &"http://127.0.0.1:1234/media/token".parse().unwrap(),
        "127.0.0.1:9999".parse().unwrap(),
        "127.0.0.1:1234"
    ));
}
