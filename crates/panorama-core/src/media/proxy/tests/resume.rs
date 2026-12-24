//! How soon a transfer that failed asks again.
use super::*;
use crate::media::fetch::{FetchRequest, FetchResponse, MediaFetch};
use futures::{StreamExt, future::BoxFuture};
use tokio::time::Instant;

#[derive(Clone, Copy)]
enum Fault {
    /// One part arrives, then the connection is cut.
    CutMoving,
    /// The connection is cut before any byte.
    CutSilent,
    /// The host answers 500.
    Broken,
}

/// Fails the first requests for the second chunk, one fault each, and notes when each came.
#[derive(Clone)]
struct Failing {
    fixture: Fixture,
    faults: Vec<Fault>,
    asked: Arc<Mutex<Vec<Instant>>>,
}

impl MediaFetch for Failing {
    fn fetch(
        &self,
        source: MediaSource,
        request: FetchRequest,
    ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
        let range = crate::media::range::header(&request.headers, "range").unwrap();
        let fault = range
            .ends_with(&format!("-{}", 2 * CHUNK_BYTES - 1))
            .then(|| {
                let mut asked = lock(&self.asked);
                asked.push(Instant::now());
                self.faults.get(asked.len() - 1).copied()
            })
            .flatten();
        let response = self.fixture.fetch(source, request);
        Box::pin(async move {
            let mut response = response.await?;
            let cut = futures::stream::once(async { Err(MediaError::Transport) });
            match fault {
                None => {}
                Some(Fault::CutMoving) => {
                    response.body = Box::pin(response.body.take(1).chain(cut));
                }
                Some(Fault::CutSilent) => response.body = Box::pin(cut),
                Some(Fault::Broken) => response.status = 500,
            }
            Ok(response)
        })
    }
}

/// How long each request for the second chunk waited after the one before it failed.
async fn waits(faults: &[Fault]) -> Vec<Duration> {
    let dir = tempfile::tempdir().unwrap();
    let mut options = ProxyOptions::default();
    options.cache.directory = dir.path().to_owned();
    options.cache.reserve_free_bytes = 0;
    let failing = Failing {
        fixture: Fixture::new(),
        faults: faults.to_vec(),
        asked: Default::default(),
    };
    let mut proxy = MediaProxy::with_fetch(options, Arc::new(failing.clone()), None)
        .await
        .unwrap();
    let handle = proxy.create_session(Fixture::source()).await.unwrap();
    let bytes = read(&handle, CHUNK_BYTES, 2 * CHUNK_BYTES - 1)
        .await
        .unwrap();
    let chunk = CHUNK_BYTES as usize;
    assert_eq!(bytes, failing.fixture.0.bytes.slice(chunk..2 * chunk));
    proxy.close().await;
    let asked = lock(&failing.asked).clone();
    asked.windows(2).map(|pair| pair[1] - pair[0]).collect()
}

#[tokio::test(start_paused = true)]
async fn a_transfer_cut_while_bytes_were_flowing_resumes_at_once() {
    assert_eq!(waits(&[Fault::CutMoving]).await, [Duration::ZERO]);
}

#[tokio::test(start_paused = true)]
async fn a_transfer_that_got_nothing_or_keeps_being_cut_backs_off() {
    let least = |wait: Duration, ms| {
        assert!(wait >= Duration::from_millis(ms), "{wait:?} under {ms} ms");
    };
    let [wait] = waits(&[Fault::Broken]).await[..] else {
        panic!("one retry");
    };
    least(wait, 500);
    // A host that takes no connection is left alone for longer.
    let [wait] = waits(&[Fault::CutSilent]).await[..] else {
        panic!("one retry");
    };
    least(wait, 2_000);
    // Only the first cut is free.
    let [first, second] = waits(&[Fault::CutMoving, Fault::CutMoving]).await[..] else {
        panic!("two retries");
    };
    assert_eq!(first, Duration::ZERO);
    least(second, 1_000);
}
