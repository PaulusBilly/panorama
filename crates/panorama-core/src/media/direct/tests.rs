use super::*;
use crate::media::fetch::FetchResponse;
use futures::future::BoxFuture;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

/// Answers every probe with one canned response from `final_url`.
struct Canned {
    status: u16,
    headers: Vec<(&'static str, &'static str)>,
    final_url: &'static str,
    error: Option<MediaError>,
    calls: Arc<AtomicUsize>,
}

impl Canned {
    fn ranged(final_url: &'static str) -> Self {
        Self {
            status: 206,
            headers: vec![
                ("content-range", "bytes 0-0/1000"),
                ("content-length", "1"),
                ("content-type", "video/mp4"),
            ],
            final_url,
            error: None,
            calls: Arc::default(),
        }
    }
}

impl MediaFetch for Canned {
    fn fetch(
        &self,
        _source: MediaSource,
        request: FetchRequest,
    ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(request.method, Method::GET);
        assert_eq!(request.headers.len(), 1, "the probe sends only Range");
        assert_eq!(header(&request.headers, "range"), Some("bytes=0-0"));
        let result = match &self.error {
            Some(error) => Err(error.clone()),
            None => {
                let mut headers = HeaderMap::new();
                for (name, value) in &self.headers {
                    headers.insert(*name, HeaderValue::from_static(value));
                }
                Ok(FetchResponse {
                    status: self.status,
                    headers,
                    body: Box::pin(futures::stream::empty()),
                    final_source: MediaSource::new(self.final_url).unwrap(),
                })
            }
        };
        Box::pin(async move { result })
    }
}

fn source(url: &str) -> MediaSource {
    MediaSource::new(url).unwrap()
}

#[tokio::test]
async fn a_tls_range_source_goes_direct_at_its_final_url() {
    let fetch = Canned::ranged("https://cdn.invalid/final.mkv?sig=private-token");
    let direct = qualify(
        &fetch,
        source("https://addon.invalid/play?token=private-token"),
    )
    .await
    .unwrap();
    assert_eq!(
        direct.source.as_str(),
        "https://cdn.invalid/final.mkv?sig=private-token"
    );
    assert_eq!(direct.size, 1000);
    let debug = format!("{direct:?}");
    assert!(!debug.contains("cdn.invalid") && !debug.contains("private-token"));
}

#[tokio::test]
async fn cleartext_stays_on_the_proxy_without_a_probe() {
    let fetch = Canned::ranged("https://cdn.invalid/final.mkv");
    assert_eq!(
        qualify(&fetch, source("http://addon.invalid/play"))
            .await
            .unwrap_err(),
        ProxyReason::Cleartext
    );
    assert_eq!(fetch.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_redirect_down_to_cleartext_stays_on_the_proxy() {
    let fetch = Canned::ranged("http://cdn.invalid/final.mkv");
    assert_eq!(
        qualify(&fetch, source("https://addon.invalid/play"))
            .await
            .unwrap_err(),
        ProxyReason::Cleartext
    );
}

#[tokio::test]
async fn unranged_manifest_and_failed_sources_stay_on_the_proxy() {
    let mut whole = Canned::ranged("https://cdn.invalid/a");
    whole.status = 200;
    let mut no_range = Canned::ranged("https://cdn.invalid/a");
    no_range
        .headers
        .retain(|(name, _)| *name != "content-range");
    let mut playlist = Canned::ranged("https://cdn.invalid/a");
    playlist.headers[2] = ("content-type", "application/vnd.apple.mpegURL");
    let mut page = Canned::ranged("https://cdn.invalid/a");
    page.headers[2] = ("content-type", "text/html; charset=utf-8");
    let mut busy = Canned::ranged("https://cdn.invalid/a");
    busy.status = 503;
    let mut refused = Canned::ranged("https://cdn.invalid/a");
    refused.error = Some(MediaError::InvalidDestination);
    for (fetch, reason) in [
        (whole, ProxyReason::NotRanged),
        (no_range, ProxyReason::NotRanged),
        (playlist, ProxyReason::Manifest),
        (page, ProxyReason::Manifest),
        (busy, ProxyReason::Probe(MediaError::Status(503))),
        (refused, ProxyReason::Probe(MediaError::InvalidDestination)),
    ] {
        assert_eq!(
            qualify(&fetch, source("https://addon.invalid/play"))
                .await
                .unwrap_err(),
            reason
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_silent_source_falls_back_after_the_probe_timeout() {
    struct Silent;
    impl MediaFetch for Silent {
        fn fetch(
            &self,
            _: MediaSource,
            _: FetchRequest,
        ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
            Box::pin(futures::future::pending())
        }
    }
    assert_eq!(
        qualify(&Silent, source("https://addon.invalid/play"))
            .await
            .unwrap_err(),
        ProxyReason::Probe(MediaError::Timeout)
    );
}
