use std::sync::atomic::Ordering;

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

use super::{
    fixture::{Origin, Proxy, body},
    *,
};

/// A client that trusts `origin`.
fn client(dns: SafeDns, proxy: SystemProxy, origin: &fixture::Origin) -> GuardedClient {
    GuardedClient::build(dns, Some(proxy), || {
        Client::builder().add_root_certificate(origin.certificate.clone())
    })
    .unwrap()
}

async fn get(client: &GuardedClient, url: &str) -> Result<Response, GuardedError> {
    let url: Url = url.parse().unwrap();
    client.send(&url, |client| client.get(url.clone())).await
}

async fn text(client: &GuardedClient, url: &str) -> String {
    get(client, url).await.unwrap().text().await.unwrap()
}

#[tokio::test]
async fn an_https_host_that_cannot_be_reached_directly_is_asked_for_through_the_proxy() {
    let origin = Origin::start(|_| body("film")).await;
    let proxy = Proxy::start(origin.address).await;
    let client = client(SafeDns::answering(&[]), proxy.system(), &origin);
    assert_eq!(text(&client, "https://media.example/film").await, "film");
    let asked = proxy.asked.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].starts_with("connect media.example:443 "));
}

#[tokio::test]
async fn a_plain_http_host_is_never_asked_for_through_the_proxy() {
    let origin = Origin::start(|_| body("film")).await;
    let proxy = Proxy::start(origin.address).await;
    let hidden = client(SafeDns::answering(&[]), proxy.system(), &origin);
    assert!(get(&hidden, "http://media.example/film").await.is_err());
    // Found, but closing every connection.
    origin.refusing.store(true, Ordering::SeqCst);
    let refused = GuardedClient::build(SafeDns::answering(&[]), Some(proxy.system()), || {
        Client::builder().resolve("media.example", origin.address)
    })
    .unwrap();
    let url = format!("http://media.example:{}/film", origin.address.port());
    assert!(get(&refused, &url).await.is_err());
    assert_eq!(origin.connections(), 1);
    assert_eq!(proxy.requests(), 0);
}

/// The lookup here is cut short before it can say the host is on this computer.
#[tokio::test]
async fn a_host_slow_to_say_it_is_this_computer_gets_nothing_from_a_plain_service_there() {
    let service = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = Proxy::start(service.local_addr().unwrap()).await;
    let heard = Arc::<Mutex<Vec<u8>>>::default();
    let hearing = Arc::clone(&heard);
    let service = tokio::spawn(async move {
        loop {
            let (mut socket, _) = service.accept().await.unwrap();
            let mut buffer = [0; 4096];
            let read = socket.read(&mut buffer).await.unwrap_or(0);
            hearing.lock().unwrap().extend_from_slice(&buffer[..read]);
            let _ = socket.write_all(body("secret").as_bytes()).await;
        }
    });
    let late = || {
        let delay = CONNECT + Duration::from_secs(2);
        let dns = SafeDns::answering_after(delay, &["127.0.0.1"]);
        GuardedClient::build(dns, Some(proxy.system()), Client::builder).unwrap()
    };
    let (plain, secure) = (late(), late());
    let (plain, secure) = tokio::join!(
        get(&plain, "http://media.example/private"),
        get(&secure, "https://media.example/private"),
    );
    service.abort();
    assert!(plain.unwrap_err().is_timeout());
    assert!(secure.is_err());
    let asked = proxy.asked.lock().unwrap();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].starts_with("connect media.example:443 "));
    // The tunnel got there, and the request was never said.
    let heard = heard.lock().unwrap();
    assert!(!heard.is_empty());
    assert!(!heard.windows(8).any(|part| part == b"/private"));
}

#[tokio::test]
async fn the_proxy_is_never_asked_for_a_forbidden_or_local_host() {
    let origin = Origin::start(|_| body("secret")).await;
    let proxy = Proxy::start(origin.address).await;
    // The name was found, but only on this computer.
    for address in ["127.0.0.1", "169.254.169.254", "::1"] {
        let client = client(SafeDns::answering(&[address]), proxy.system(), &origin);
        let error = get(&client, "https://media.example/film")
            .await
            .unwrap_err();
        assert!(is_forbidden(&error), "{address}");
    }
    // Also on a public address, which failed: 192.0.2.0/24 is never routed, port 1 not served.
    let mixed = client(
        SafeDns::answering(&["127.0.0.1", "192.0.2.1"]),
        proxy.system(),
        &origin,
    );
    let error = get(&mixed, "https://media.example:1/film")
        .await
        .unwrap_err();
    assert!(!is_forbidden(&error));
    // The name wasn't found here, and the proxy might find it on its own computer.
    let client = client(SafeDns::answering(&[]), proxy.system(), &origin);
    for host in ["localhost", "app.localhost", "nas", "localhost.", "nas.lan"] {
        let url = format!("https://{host}/film");
        assert!(get(&client, &url).await.is_err());
    }
    assert_eq!(proxy.requests(), 0);
}

#[tokio::test]
async fn a_forbidden_address_in_the_url_is_refused_before_anything_is_sent() {
    let origin = Origin::start(|_| body("secret")).await;
    let proxy = Proxy::start(origin.address).await;
    let client = client(SafeDns::answering(&[]), proxy.system(), &origin);
    let port = origin.address.port();
    for host in ["127.0.0.1", "[::ffff:127.0.0.1]", "169.254.169.254"] {
        for scheme in ["http", "https"] {
            let error = get(&client, &format!("{scheme}://{host}:{port}/private"))
                .await
                .unwrap_err();
            assert!(is_forbidden(&error), "{scheme} {host}");
            assert!(matches!(error, GuardedError::Forbidden(_)));
        }
    }
    assert_eq!((origin.connections(), proxy.requests()), (0, 0));
}

#[tokio::test]
async fn an_address_the_system_keeps_off_its_proxy_stays_off_it() {
    let origin = Origin::start(|_| body("film")).await;
    let proxy = Proxy::start(origin.address).await;
    let client = client(
        SafeDns::answering(&[]),
        proxy.system_except("media.example"),
        &origin,
    );
    assert!(get(&client, "https://media.example/film").await.is_err());
    assert_eq!(proxy.requests(), 0);
    assert!(get(&client, "https://other.example/film").await.is_ok());
}

#[tokio::test]
async fn an_origin_only_the_proxy_reaches_is_asked_for_there_first_until_that_fails() {
    let behind = Origin::start(|_| body("proxied")).await;
    let direct = Origin::start(|_| body("direct")).await;
    let mut proxy = Proxy::start(behind.address).await;
    let client = GuardedClient::build(SafeDns::answering(&[]), Some(proxy.system()), || {
        Client::builder()
            .add_root_certificate(behind.certificate.clone())
            .add_root_certificate(direct.certificate.clone())
            .resolve("media.example", direct.address)
    })
    .unwrap();
    let url = format!("https://media.example:{}/film", direct.address.port());
    let origin = url.parse::<Url>().unwrap().origin();

    direct.refusing.store(true, Ordering::SeqCst);
    assert_eq!(text(&client, &url).await, "proxied");
    assert_eq!((direct.connections(), proxy.requests()), (1, 1));

    // It would answer directly now, but isn't asked.
    direct.refusing.store(false, Ordering::SeqCst);
    assert_eq!(text(&client, &url).await, "proxied");
    assert_eq!((direct.connections(), proxy.requests()), (1, 2));

    proxy.stop().await;
    assert_eq!(text(&client, &url).await, "direct");
    assert_eq!(direct.connections(), 2);
    assert!(client.proxy_first.attempt(origin).is_none());
}

#[tokio::test]
async fn an_origin_reached_directly_is_not_asked_for_through_the_proxy_first() {
    let origin = Origin::start(|_| body("direct")).await;
    let proxy = Proxy::start(origin.address).await;
    let client = GuardedClient::build(SafeDns::answering(&[]), Some(proxy.system()), || {
        Client::builder()
            .add_root_certificate(origin.certificate.clone())
            .resolve("media.example", origin.address)
    })
    .unwrap();
    let url = format!("https://media.example:{}/film", origin.address.port());
    for _ in 0..2 {
        assert_eq!(text(&client, &url).await, "direct");
    }
    assert_eq!((origin.connections(), proxy.requests()), (2, 0));
}

fn numbered(port: usize) -> url::Origin {
    let url: Url = format!("https://media.example:{port}/").parse().unwrap();
    url.origin()
}

#[tokio::test(start_paused = true)]
async fn origins_asked_for_through_the_proxy_first_are_bounded_and_expire() {
    let origins = ProxyFirst::default();
    for port in 1..=MAX_ORIGINS + 1 {
        origins.add(numbered(port));
        tokio::time::advance(Duration::from_millis(1)).await;
    }
    assert_eq!(origins.lock().len(), MAX_ORIGINS);
    assert!(origins.attempt(numbered(1)).is_none(), "the oldest went");
    assert!(origins.attempt(numbered(MAX_ORIGINS + 1)).is_some());
    tokio::time::advance(PROXY_FIRST).await;
    assert!(origins.attempt(numbered(MAX_ORIGINS + 1)).is_none());
}

#[tokio::test(start_paused = true)]
async fn a_proxy_the_caller_gave_up_waiting_for_is_not_asked_first_again() {
    let origins = ProxyFirst::default();
    origins.add(numbered(1));
    drop(origins.attempt(numbered(1)).unwrap());
    // Slow, but it answered.
    let slow = origins.attempt(numbered(1)).unwrap();
    tokio::time::advance(CONNECT_BEFORE_PROXY).await;
    slow.end(true);
    let abandoned = origins.attempt(numbered(1)).unwrap();
    tokio::time::advance(CONNECT_BEFORE_PROXY).await;
    drop(abandoned);
    assert!(origins.attempt(numbered(1)).is_none());
}

#[test]
fn a_proxy_of_a_kind_reqwest_was_not_built_for_is_not_tried() {
    let proxy = SystemProxy::at("socks5://127.0.0.1:1080", "");
    assert!(!proxy.applies(&"https://media.example/".parse().unwrap()));
    assert!(proxy.hosts().is_empty());
}

#[test]
fn no_proxy_on_invalid_does_not_disable_the_proxy() {
    let proxy = SystemProxy::at("http://127.0.0.1:8080", ".invalid");
    assert_eq!(proxy.hosts(), ["127.0.0.1"]);
    assert!(proxy.applies(&"https://media.example/film".parse().unwrap()));
    let disabled = SystemProxy::at("http://127.0.0.1:8080", "*");
    assert!(disabled.hosts().is_empty());
}

#[tokio::test]
async fn a_host_kept_off_the_proxy_still_gets_the_full_direct_connect_budget() {
    let origin = Origin::start(|_| body("direct")).await;
    let proxy = Proxy::start(origin.address).await;
    // Delayed past CONNECT_BEFORE_PROXY (4 s) yet inside CONNECT (7 s).
    let slow = SafeDns::answering_after(CONNECT_BEFORE_PROXY + Duration::from_millis(500), &[]);
    let client = client(slow, proxy.system_except("media.example"), &origin);
    let started = std::time::Instant::now();
    let error = get(&client, "https://media.example/film")
        .await
        .unwrap_err();
    assert!(!error.is_timeout(), "should wait past 4 s, got {error:?}");
    assert!(
        started.elapsed() >= CONNECT_BEFORE_PROXY + Duration::from_millis(400),
        "returned too early: {:?}",
        started.elapsed()
    );
    assert_eq!(proxy.requests(), 0);
}

#[tokio::test]
async fn the_proxys_client_looks_up_nothing_but_the_proxy() {
    let dns = ProxyDns(vec!["localhost".into()]);
    assert!(dns.resolve("LOCALHOST".parse().unwrap()).await.is_ok());
    assert!(dns.resolve("media.example".parse().unwrap()).await.is_err());
}
