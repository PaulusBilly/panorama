use super::*;

#[test]
fn address_classifier_blocks_local_destinations_and_preserves_lan_servers() {
    for address in [
        "127.0.0.1",
        "127.255.255.255",
        "0.0.0.0",
        "169.254.0.1",
        "169.254.169.254",
        "169.254.255.255",
        "::1",
        "::",
        "fe80::1",
        "febf:ffff::1",
        "::ffff:127.0.0.1",
        "::ffff:127.9.8.7",
        "::ffff:0.0.0.0",
        "::ffff:169.254.169.254",
    ] {
        assert!(forbidden_address(address.parse().unwrap()), "{address}");
    }
    for address in [
        "10.0.0.1",
        "172.16.0.1",
        "192.168.1.1",
        "126.255.255.255",
        "128.0.0.1",
        "169.253.255.255",
        "169.255.0.0",
        "8.8.8.8",
        "2001:db8::1",
        "fc00::1",
        "fe7f::1",
        "fec0::1",
        "::ffff:192.168.1.1",
    ] {
        assert!(!forbidden_address(address.parse().unwrap()), "{address}");
    }
}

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

use proptest::prelude::*;

/// Any IPv4 address, with the blocked and private ranges drawn often enough to matter.
fn ipv4() -> impl Strategy<Value = std::net::Ipv4Addr> {
    let within = |first: u32, size: u32| (0..size).prop_map(move |rest| first + rest);
    prop_oneof![
        4 => any::<u32>(),
        2 => within(0x7f00_0000, 1 << 24),
        2 => within(0xa9fe_0000, 1 << 16),
        1 => Just(0),
        1 => within(0x0a00_0000, 1 << 24),
        1 => within(0xc0a8_0000, 1 << 16),
    ]
    .prop_map(std::net::Ipv4Addr::from)
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Guards an IPv4 address written as IPv6 getting past the filter (0e45388af).
    #[test]
    fn an_ipv4_mapped_address_is_blocked_exactly_when_the_ipv4_one_is(address in ipv4()) {
        prop_assert_eq!(
            forbidden_address(address.to_ipv6_mapped().into()),
            forbidden_address(address.into()),
            "{}",
            address
        );
    }
}
