use super::*;
use crate::guarded::fixture::{Origin, Proxy, body, redirect};

#[test]
fn literal_ip_sources_reject_forbidden_destinations_without_exposing_urls() {
    for host in [
        "127.0.0.1",
        "127.9.8.7",
        "2130706433",
        "0x7f000001",
        "0.0.0.0",
        "169.254.169.254",
        "[::1]",
        "[::]",
        "[fe80::1]",
        "[::ffff:127.9.8.7]",
        "[::ffff:169.254.169.254]",
    ] {
        for scheme in ["http", "https"] {
            let url = format!("{scheme}://{host}:1234/private?secret=token");
            let error = MediaSource::new(&url).unwrap_err();
            assert_eq!(error, MediaError::InvalidDestination);
            assert!(!error.to_string().contains(&url));
            assert!(!format!("{error:?}").contains("secret"));
        }
    }
    for host in [
        "10.0.0.1",
        "172.16.1.1",
        "192.168.1.1",
        "[::ffff:192.168.1.1]",
        "media.example",
    ] {
        assert!(MediaSource::new(&format!("http://{host}/film")).is_ok());
    }
}

#[tokio::test]
async fn production_transport_rejects_loopback_dns_with_sanitized_error() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let contacted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let accepted = contacted.clone();
    let source = MediaSource::new(&format!(
        "http://localhost:{}/private?secret=token",
        listener.local_addr().unwrap().port()
    ))
    .unwrap();
    let upstream = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        accepted.store(true, std::sync::atomic::Ordering::SeqCst);
        let service = hyper::service::service_fn(|_| async {
            Ok::<_, std::convert::Infallible>(http::Response::new(http_body_util::Full::new(
                Bytes::from_static(b"private service"),
            )))
        });
        let _ = hyper::server::conn::http1::Builder::new()
            .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
            .await;
    });
    let result = HttpMediaFetch::new()
        .unwrap()
        .fetch(
            source,
            FetchRequest {
                method: Method::GET,
                headers: HeaderMap::new(),
            },
        )
        .await;
    upstream.abort();
    assert!(matches!(result, Err(MediaError::InvalidDestination)));
    assert!(!contacted.load(std::sync::atomic::Ordering::SeqCst));
}

#[tokio::test]
async fn media_requests_name_panorama_as_the_user_agent() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen = Arc::new(std::sync::Mutex::new(None));
    let recorded = seen.clone();
    let upstream = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let service = hyper::service::service_fn(move |request: http::Request<_>| {
            *recorded.lock().unwrap() = request
                .headers()
                .get(http::header::USER_AGENT)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            async {
                Ok::<_, std::convert::Infallible>(http::Response::new(http_body_util::Full::new(
                    Bytes::from_static(b"x"),
                )))
            }
        });
        let _ = hyper::server::conn::http1::Builder::new()
            .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
            .await;
    });
    let source =
        MediaSource::new(&format!("http://upstream.invalid:{}/film", address.port())).unwrap();
    HttpMediaFetch::for_test(address)
        .unwrap()
        .fetch(
            source,
            FetchRequest {
                method: Method::GET,
                headers: HeaderMap::new(),
            },
        )
        .await
        .unwrap();
    upstream.abort();
    assert_eq!(
        seen.lock().unwrap().as_deref(),
        Some(crate::http::USER_AGENT)
    );
}

/// Serves one request on `listener`, answering with `location` as a redirect when given, and
/// records the request's headers.
fn record_one(
    listener: tokio::net::TcpListener,
    location: Option<String>,
) -> (
    Arc<std::sync::Mutex<Option<HeaderMap>>>,
    tokio::task::JoinHandle<()>,
) {
    let seen = Arc::new(std::sync::Mutex::new(None));
    let recorded = seen.clone();
    let task = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let service = hyper::service::service_fn(move |request: http::Request<_>| {
            *recorded.lock().unwrap() = Some(request.headers().clone());
            let location = location.clone();
            async move {
                let mut response =
                    http::Response::new(http_body_util::Full::new(Bytes::from_static(b"x")));
                if let Some(location) = location {
                    *response.status_mut() = http::StatusCode::FOUND;
                    response.headers_mut().insert(
                        http::header::LOCATION,
                        http::HeaderValue::from_str(&location).unwrap(),
                    );
                }
                Ok::<_, std::convert::Infallible>(response)
            }
        });
        let _ = hyper::server::conn::http1::Builder::new()
            .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
            .await;
    });
    (seen, task)
}

#[tokio::test]
async fn addon_headers_are_sent_and_credentials_stay_with_their_origin() {
    let first = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = first.local_addr().unwrap();
    // Another port is another origin.
    let elsewhere = format!(
        "http://upstream.invalid:{}/film",
        second.local_addr().unwrap().port()
    );
    let (at_first, first_task) = record_one(first, Some(elsewhere));
    let (at_second, second_task) = record_one(second, None);
    let source = MediaSource::with_headers(
        &format!("http://upstream.invalid:{}/start", address.port()),
        [
            ("Referer", "https://site.invalid/"),
            ("Cookie", "session=private"),
            ("X-Api-Key", "secret"),
            ("User-Agent", "Addon/1.0"),
            ("Range", "bytes=9-"),
            ("Bad Name", "x"),
        ],
    )
    .unwrap();
    assert!(source.has_headers());
    let mut headers = HeaderMap::new();
    headers.insert(
        http::header::RANGE,
        http::HeaderValue::from_static("bytes=0-0"),
    );
    let response = HttpMediaFetch::for_test(address)
        .unwrap()
        .fetch(
            source,
            FetchRequest {
                method: Method::GET,
                headers,
            },
        )
        .await
        .unwrap();
    first_task.abort();
    second_task.abort();
    assert_eq!(response.status, 200);
    assert!(response.final_source.has_headers());
    let header = |seen: &Arc<std::sync::Mutex<Option<HeaderMap>>>, name: http::HeaderName| {
        seen.lock().unwrap().as_ref().and_then(|headers| {
            headers
                .get(name)
                .map(|value| value.to_str().unwrap().to_owned())
        })
    };
    use http::header::{COOKIE, RANGE, REFERER, USER_AGENT};
    assert_eq!(
        header(&at_first, REFERER).as_deref(),
        Some("https://site.invalid/")
    );
    assert_eq!(
        header(&at_first, COOKIE).as_deref(),
        Some("session=private")
    );
    // The addon's User-Agent replaces Panorama's; its Range never replaces the one asked for.
    assert_eq!(header(&at_first, USER_AGENT).as_deref(), Some("Addon/1.0"));
    assert_eq!(header(&at_first, RANGE).as_deref(), Some("bytes=0-0"));
    assert_eq!(
        header(&at_second, REFERER).as_deref(),
        Some("https://site.invalid/")
    );
    assert_eq!(header(&at_second, COOKIE), None);
    // A token under any name stays with its origin; the User-Agent follows.
    let token = http::HeaderName::from_static("x-api-key");
    assert_eq!(header(&at_first, token.clone()).as_deref(), Some("secret"));
    assert_eq!(header(&at_second, token), None);
    assert_eq!(header(&at_second, USER_AGENT).as_deref(), Some("Addon/1.0"));
}

#[test]
fn addon_headers_are_bounded() {
    let many: Vec<(String, String)> = (0..40).map(|i| (format!("x-h{i}"), "v".into())).collect();
    let source = MediaSource::with_headers(
        "https://media.invalid/film",
        many.iter()
            .map(|(name, value)| (name.as_str(), value.as_str())),
    )
    .unwrap();
    assert_eq!(source.headers().len(), 16);
    let huge = "v".repeat(5000);
    let source =
        MediaSource::with_headers("https://media.invalid/film", [("x-big", huge.as_str())])
            .unwrap();
    assert!(!source.has_headers());
    // Headers never make an invalid destination valid.
    assert!(MediaSource::with_headers("ftp://media.invalid/film", [("referer", "x")]).is_err());
}

#[tokio::test]
async fn an_addons_notice_clip_is_a_failure_and_a_file_hosts_clip_is_not() {
    for (location, expected) in [
        ("/static/downloading.mp4", Some(Notice::NotReady)),
        ("/static/429.mp4", Some(Notice::Limited)),
        ("/static/500.mp4", Some(Notice::ServerError)),
        ("/static/download_failed.mp4", Some(Notice::Unavailable)),
        ("/static/payment_required.mp4", Some(Notice::Account)),
        ("/static/payment-required.mp4", Some(Notice::Account)),
        ("/static/unauthorized.mp4", Some(Notice::Account)),
        ("/static/unauthorised.mp4", Some(Notice::Account)),
        ("/static/invalid_apikey.mp4", Some(Notice::Account)),
        ("/static/access_denied.mp4", Some(Notice::Account)),
        ("/static/expired_apikey.mp4", Some(Notice::Account)),
        ("/videos/downloading_v3.mp4", Some(Notice::NotReady)),
        ("/videos/downloading_v12.mp4", Some(Notice::NotReady)),
        ("/videos/unavail_v3.mp4", Some(Notice::Unavailable)),
        ("/videos/limit_v3.mp4", Some(Notice::Limited)),
        ("/videos/access_denied_v3.mp4", Some(Notice::Account)),
        ("/videos/invalid_apikey_v3.mp4", Some(Notice::Account)),
        // A film may sit in the same folder, under any other name.
        ("/videos/film.mp4", None),
        ("/videos/Film_v3.mp4", None),
        ("/videos/downloading.mp4", None),
        ("/videos/downloading_v.mp4", None),
        ("/videos/downloading_vf.mp4", None),
        ("/videos/films/downloading_v3.mp4", None),
        ("http://cdn.invalid/videos/downloading_v3.mp4", None),
        ("/files/downloading.mp4", None),
        ("http://cdn.invalid/static/film.mp4", None),
    ] {
        let source = MediaSource::new("http://addon.invalid/playback/private").unwrap();
        let next = source.redirect(location).unwrap();
        assert_eq!(source.notice(&next), expected, "{location}");
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (_, task) = record_one(listener, Some("/static/downloading.mp4".into()));
    let source =
        MediaSource::new(&format!("http://upstream.invalid:{}/play", address.port())).unwrap();
    let request = FetchRequest {
        method: Method::GET,
        headers: HeaderMap::new(),
    };
    let result = HttpMediaFetch::for_test(address)
        .unwrap()
        .fetch(source, request)
        .await;
    task.abort();
    assert_eq!(result.err(), Some(MediaError::Notice(Notice::NotReady)));
}

/// Answers with `parts` in turn, then never ends when `hangs`.
struct Parts {
    status: u16,
    encoding: Option<&'static str>,
    parts: Vec<&'static [u8]>,
    hangs: bool,
}

impl MediaFetch for Parts {
    fn fetch(
        &self,
        source: MediaSource,
        request: FetchRequest,
    ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
        assert_eq!(request.headers[http::header::ACCEPT_ENCODING], "identity");
        let mut headers = HeaderMap::new();
        if let Some(encoding) = self.encoding {
            headers.insert(
                http::header::CONTENT_ENCODING,
                HeaderValue::from_static(encoding),
            );
        }
        let parts = self.parts.clone().into_iter().map(|part| Ok(part.into()));
        let rest = if self.hangs {
            futures::stream::pending().left_stream()
        } else {
            futures::stream::empty().right_stream()
        };
        let response = FetchResponse {
            status: self.status,
            headers,
            body: Box::pin(futures::stream::iter(parts.collect::<Vec<_>>()).chain(rest)),
            final_source: source,
        };
        Box::pin(async move { Ok(response) })
    }
}

#[tokio::test(start_paused = true)]
async fn a_small_file_is_read_whole_or_not_at_all() {
    let read = |status, parts: &[&'static [u8]], hangs| {
        let fetch = Parts {
            status,
            encoding: None,
            parts: parts.to_vec(),
            hangs,
        };
        let source = MediaSource::new("https://subs.invalid/a.srt").unwrap();
        async move { small_file(&fetch, source, 4, Duration::from_secs(20)).await }
    };
    assert_eq!(read(200, &[b"ab", b"cd"], false).await.unwrap(), b"abcd");
    assert_eq!(
        read(200, &[b"ab", b"cd", b"e"], true).await,
        Err(MediaError::Representation("File is too large")),
    );
    assert_eq!(
        read(404, &[b"ab"], false).await,
        Err(MediaError::Status(404))
    );
    assert_eq!(read(200, &[b"ab"], true).await, Err(MediaError::Timeout));
}

#[tokio::test]
async fn a_small_file_that_comes_compressed_is_refused_rather_than_misread() {
    let read = |encoding| {
        let fetch = Parts {
            status: 200,
            encoding,
            parts: vec![b"ab"],
            hangs: false,
        };
        let source = MediaSource::new("https://subs.invalid/a.srt").unwrap();
        async move { small_file(&fetch, source, 4, Duration::from_secs(20)).await }
    };
    for plain in [None, Some("identity"), Some("Identity")] {
        assert_eq!(read(plain).await.unwrap(), b"ab");
    }
    for packed in ["gzip", "br", "identity, gzip"] {
        assert_eq!(
            read(Some(packed)).await,
            Err(MediaError::Representation("File is compressed")),
        );
    }
}

/// A transport whose hosts are found at `addresses`, or not at all, on a system with `proxy`.
/// It trusts `origin`.
fn behind(proxy: &Proxy, origin: &Origin, addresses: &[&str]) -> HttpMediaFetch {
    let dns = crate::dns::SafeDns::answering(addresses);
    let client = GuardedClient::build(dns, Some(proxy.system()), || {
        HttpMediaFetch::builder().add_root_certificate(origin.certificate.clone())
    });
    HttpMediaFetch::from_client(client).unwrap()
}

async fn status(fetch: &HttpMediaFetch, source: MediaSource) -> Result<u16, MediaError> {
    let request = FetchRequest {
        method: Method::GET,
        headers: HeaderMap::new(),
    };
    fetch.fetch(source, request).await.map(|found| found.status)
}

#[tokio::test]
async fn media_falls_back_to_the_proxy_and_checks_every_redirect_there() {
    let origin =
        Origin::start(
            |line| match line.split("to=").nth(1).and_then(|to| to.split(' ').next()) {
                Some(to) => redirect(to),
                None => body("film"),
            },
        )
        .await;
    let proxy = Proxy::start(origin.address).await;
    let fetch = behind(&proxy, &origin, &[]);
    let source = |to: &str| {
        let url = format!("https://media.example/play?to={to}");
        MediaSource::with_headers(
            &url,
            [
                ("Cookie", "id=secret"),
                ("Authorization", "secret"),
                ("Referer", "http://a.b/"),
            ],
        )
        .unwrap()
    };
    assert_eq!(
        status(&fetch, source("https://cdn.example/film")).await,
        Ok(200)
    );
    {
        let tunnels = proxy.asked.lock().unwrap();
        assert!(tunnels[0].starts_with("connect media.example:443 "));
        assert!(tunnels[1].starts_with("connect cdn.example:443 "));
        assert_eq!(tunnels.len(), 2);
        assert!(!tunnels.iter().any(|head| head.contains("secret")));
        let asked = origin.asked.lock().unwrap();
        assert!(asked[0].starts_with("get /play"));
        assert!(asked[0].contains("id=secret"));
        assert!(asked[1].starts_with("get /film"));
        assert!(!asked[1].contains("secret"), "{}", asked[1]);
        assert!(asked[1].contains("referer: http://a.b/"));
        assert_eq!(asked.len(), 2);
    }
    for (to, error) in [
        ("http://127.0.0.1/", MediaError::InvalidDestination),
        (
            "http://169.254.169.254/latest",
            MediaError::InvalidDestination,
        ),
        ("http://[::1]/", MediaError::InvalidDestination),
        ("http://user@cdn.example/", MediaError::InvalidDestination),
        ("https://localhost/", MediaError::Transport),
        ("https://nas/", MediaError::Transport),
        ("http://cdn.example/film", MediaError::Transport),
    ] {
        let before = proxy.requests();
        assert_eq!(status(&fetch, source(to)).await, Err(error), "{to}");
        assert_eq!(
            proxy.requests(),
            before + 1,
            "only the redirect itself: {to}"
        );
    }
}

#[tokio::test]
async fn media_found_on_this_computer_is_never_asked_for_through_the_proxy() {
    let origin = Origin::start(|_| body("private")).await;
    let proxy = Proxy::start(origin.address).await;
    let source = MediaSource::new("https://media.example/film").unwrap();
    let fetch = behind(&proxy, &origin, &["127.0.0.1", "169.254.169.254"]);
    assert_eq!(
        status(&fetch, source).await,
        Err(MediaError::InvalidDestination)
    );
    assert_eq!(proxy.requests(), 0);
}
