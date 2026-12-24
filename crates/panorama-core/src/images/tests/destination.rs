use super::*;

#[test]
fn internal_ip_literals_are_invalid_urls_and_private_lan_stays_allowed() {
    for host in [
        "127.0.0.1",
        "127.45.67.89",
        "[::1]",
        "[::ffff:127.0.0.1]",
        "0.0.0.0",
        "[::]",
        "169.254.169.254",
        "[fe80::1]",
        "[::ffff:169.254.169.254]",
    ] {
        let url = format!("https://{host}/image");
        assert_eq!(ImageUrl::parse(&url).unwrap_err(), ImageError::InvalidUrl);
    }
    for host in ["10.0.0.1", "172.16.0.1", "192.168.0.1", "[fd00::1]"] {
        assert!(ImageUrl::parse(&format!("https://{host}/image")).is_ok());
    }
}

#[tokio::test]
async fn production_resolver_rejects_hostname_resolving_only_to_loopback() {
    let server = server::Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let loader = ImageLoader::new(options(dir.path())).unwrap();
    let error = tokio::time::timeout(
        Duration::from_secs(3),
        loader.load(request(&server, "/png", 10, 10)),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(error, ImageError::Network);
    assert_eq!(server.connections(), 0);
}

#[tokio::test]
async fn artwork_requests_name_panorama_as_the_user_agent() {
    let server = server::Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let loader = server.loader(options(dir.path()));
    loader.load(request(&server, "/png", 10, 10)).await.unwrap();
    assert_eq!(
        server.counts.user_agent.lock().unwrap().as_deref(),
        Some(crate::http::USER_AGENT)
    );
}

fn artwork(path: &str) -> ImageRequest {
    ImageRequest {
        url: ImageUrl::parse(&format!("https://art.example{path}")).unwrap(),
        target: ImageTarget {
            max_width: 10,
            max_height: 10,
        },
    }
}

#[tokio::test]
async fn artwork_falls_back_to_the_proxy_and_checks_every_redirect_there() {
    let server = server::Server::start().await;
    let proxy = server.proxy().await;
    let dir = tempfile::tempdir().unwrap();
    let loader = server.loader_behind(&proxy, &[], options(dir.path()));
    assert!(loader.load(artwork("/to?/png")).await.is_ok());
    assert_eq!(server.requests(), 2);
    for to in [
        "https://127.0.0.1/png",
        "https://169.254.169.254/png",
        "https://[::1]/png",
        "https://localhost/png",
        "https://app.localhost/png",
        "https://nas/png",
        "http://art.example/png",
    ] {
        let before = server.requests();
        let error = loader.load(artwork(&format!("/to?{to}"))).await;
        assert_eq!(error.unwrap_err(), ImageError::Network, "{to}");
        assert_eq!(
            server.requests(),
            before + 1,
            "only the redirect itself: {to}"
        );
    }
    let asked = proxy.asked.lock().unwrap();
    let only_art = |head: &String| head.starts_with("connect art.example:443 ");
    assert!(asked.iter().all(only_art), "{asked:?}");
}

#[tokio::test]
async fn artwork_found_on_this_computer_is_never_asked_for_through_the_proxy() {
    let server = server::Server::start().await;
    let proxy = server.proxy().await;
    let dir = tempfile::tempdir().unwrap();
    let loader = server.loader_behind(&proxy, &["127.0.0.1"], options(dir.path()));
    let error = loader.load(artwork("/png")).await.unwrap_err();
    assert_eq!(error, ImageError::Network);
    assert_eq!(proxy.requests(), 0);
}

#[tokio::test]
async fn redirect_to_loopback_literal_is_rejected_before_connect() {
    let server = server::Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let loader = server.loader(options(dir.path()));
    assert_eq!(
        loader
            .load(request(&server, "/loopback", 10, 10))
            .await
            .unwrap_err(),
        ImageError::Network
    );
    assert_eq!(server.requests(), 1);
    assert_eq!(server.connections(), 1);
}

#[test]
fn tmdb_originals_are_sized_to_their_slot_and_other_images_left_alone() {
    let url = |url: &str| ImageUrl::parse(url).unwrap();
    let original = url("https://image.tmdb.org/t/p/original/a.jpg");
    assert_eq!(
        original.sized_for(768),
        url("https://image.tmdb.org/t/p/w780/a.jpg")
    );
    assert_eq!(
        original.sized_for(1024),
        url("https://image.tmdb.org/t/p/w1280/a.jpg")
    );
    assert_eq!(original.sized_for(2560), original);
    let poster = url("https://image.tmdb.org/t/p/w600_and_h900_bestv2/a.jpg");
    assert_eq!(poster.sized_for(768), poster);
    let other = url("https://images.test/t/p/original/a.jpg");
    assert_eq!(other.sized_for(768), other);
}
