//! Tower's timeout, concurrency limit and retry around reqwest next to what Panorama does now:
//! `crates/panorama-core/src/net.rs`, compiled from the app's working tree, and deadlines held
//! over the whole exchange. Everything runs against a loopback server.
#[allow(dead_code)]
#[path = "../../../crates/panorama-core/src/net.rs"]
pub mod net;

use std::{
    future::Ready,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

#[derive(Default)]
pub struct Counts {
    pub requests: AtomicUsize,
    /// Responses being sent, bodies included.
    pub open: AtomicUsize,
    pub peak: AtomicUsize,
}

/// Answers `/<body ms>/<status>` with headers at once and the body after that long, and
/// `/busy/<n>` with 503 and `Retry-After: 1` for the first `n` requests.
pub async fn server() -> (SocketAddr, Arc<Counts>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let counts = Arc::new(Counts::default());
    let shared = counts.clone();
    tokio::spawn(async move {
        while let Ok((mut connection, _)) = listener.accept().await {
            let counts = shared.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                loop {
                    head.clear();
                    while !head.ends_with(b"\r\n\r\n") {
                        match connection.read_u8().await {
                            Ok(byte) => head.push(byte),
                            Err(_) => return,
                        }
                    }
                    let line = String::from_utf8_lossy(&head);
                    let path = line.split(' ').nth(1).unwrap_or("/").to_owned();
                    let (first, second) = path[1..].split_once('/').unwrap_or(("0", "200"));
                    let count = counts.requests.fetch_add(1, Ordering::SeqCst);
                    let open = counts.open.fetch_add(1, Ordering::SeqCst) + 1;
                    counts.peak.fetch_max(open, Ordering::SeqCst);
                    let (wait, status) = match first.parse::<u64>() {
                        Ok(wait) => (wait, second.to_owned()),
                        Err(_) if count < second.parse().unwrap() => {
                            (0, "503 Busy\r\nRetry-After: 1".to_owned())
                        }
                        Err(_) => (0, "200 OK".to_owned()),
                    };
                    let head = format!("HTTP/1.1 {status}\r\nContent-Length: 4\r\n\r\n");
                    let sent = connection.write_all(head.as_bytes()).await;
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    let done = sent.is_ok() && connection.write_all(b"body").await.is_ok();
                    counts.open.fetch_sub(1, Ordering::SeqCst);
                    if !done {
                        return;
                    }
                }
            });
        }
    });
    (address, counts)
}

pub fn request(address: SocketAddr, path: &str) -> reqwest::Request {
    reqwest::Request::new(
        reqwest::Method::GET,
        format!("http://{address}/{path}").parse().unwrap(),
    )
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

/// Up to this many more tries after a server error, the shape of Tower's own examples.
#[derive(Clone)]
pub struct Again(pub usize);

impl<E> tower::retry::Policy<reqwest::Request, reqwest::Response, E> for Again {
    type Future = Ready<()>;
    fn retry(
        &mut self,
        _: &mut reqwest::Request,
        result: &mut Result<reqwest::Response, E>,
    ) -> Option<Self::Future> {
        let failed = result
            .as_ref()
            .map_or(true, |response| response.status().is_server_error());
        (failed && self.0 > 0).then(|| {
            self.0 -= 1;
            std::future::ready(())
        })
    }
    fn clone_request(&mut self, request: &reqwest::Request) -> Option<reqwest::Request> {
        request.try_clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{Network, Priority};
    use std::time::Instant;
    use tower::{Service, ServiceBuilder, ServiceExt};

    /// Tower's timeout covers the service's future, which reqwest completes at the headers.
    #[tokio::test]
    async fn towers_timeout_ends_at_the_headers() {
        let (address, _) = server().await;
        let mut tower = ServiceBuilder::new()
            .timeout(Duration::from_millis(150))
            .service(client());
        let started = Instant::now();
        let response = tower
            .ready()
            .await
            .unwrap()
            .call(request(address, "600/200"))
            .await
            .unwrap();
        assert_eq!(response.bytes().await.unwrap(), "body");
        assert!(started.elapsed() >= Duration::from_millis(600));

        let ours = tokio::time::timeout(Duration::from_millis(150), async {
            let response = client().execute(request(address, "600/200")).await.unwrap();
            response.bytes().await
        });
        assert!(ours.await.is_err());
    }

    /// So does its concurrency limit: bodies, which are the traffic, are not counted.
    #[tokio::test]
    async fn towers_concurrency_limit_lets_bodies_overlap() {
        let (address, counts) = server().await;
        let tower = ServiceBuilder::new().concurrency_limit(1).service(client());
        futures::future::join_all((0..4).map(|_| {
            let tower = tower.clone();
            async move {
                let response = tower.oneshot(request(address, "200/200")).await.unwrap();
                response.bytes().await.unwrap()
            }
        }))
        .await;
        assert!(counts.peak.load(Ordering::SeqCst) > 1);

        let (address, counts) = server().await;
        let (network, client) = (Network::default(), client());
        let _play = network.play();
        futures::future::join_all((0..4).map(|_| {
            let (class, client) = (network.class(Priority::Visible), client.clone());
            async move {
                let _turn = class.admit().await;
                let response = client.execute(request(address, "200/200")).await.unwrap();
                response.bytes().await.unwrap()
            }
        }))
        .await;
        assert_eq!(counts.peak.load(Ordering::SeqCst), 1);
    }

    /// A semaphore is first come, first served: what the user chose waits behind guesses.
    #[tokio::test]
    async fn towers_concurrency_limit_has_no_priorities() {
        let (address, _) = server().await;
        // The body is read inside the service, so this limit does cover whole exchanges.
        let whole = {
            let client = client();
            tower::service_fn(move |request: reqwest::Request| {
                let client = client.clone();
                async move { client.execute(request).await?.bytes().await }
            })
        };
        let tower = ServiceBuilder::new().concurrency_limit(1).service(whole);
        let guesses: Vec<_> = (0..4)
            .map(|_| tokio::spawn(tower.clone().oneshot(request(address, "100/200"))))
            .collect();
        tokio::time::sleep(Duration::from_millis(20)).await;
        let started = Instant::now();
        tower.oneshot(request(address, "0/200")).await.unwrap();
        assert!(started.elapsed() >= Duration::from_millis(300));
        drop(guesses);

        let (network, client) = (Network::default(), client());
        let play = network.play();
        play.report(crate::net::Need::Healthy);
        for _ in 0..4 {
            let (class, client) = (network.class(Priority::Speculative), client.clone());
            tokio::spawn(async move {
                let _turn = class.admit().await;
                let response = client.execute(request(address, "100/200")).await.unwrap();
                response.bytes().await.unwrap()
            });
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        let started = Instant::now();
        let _turn = network.class(Priority::Selected).admit().await;
        let response = client.execute(request(address, "0/200")).await.unwrap();
        response.bytes().await.unwrap();
        assert!(started.elapsed() < Duration::from_millis(80));
    }

    /// Around a caller that already retries, every layer multiplies, and a simple policy asks
    /// again at once although the server said when.
    #[tokio::test]
    async fn stacked_retries_multiply_and_skip_retry_after() {
        let (address, counts) = server().await;
        let tower = ServiceBuilder::new().retry(Again(2)).service(client());
        let started = Instant::now();
        // A range's own two tries, as the proxy and the addon client each have theirs.
        for _ in 0..2 {
            let response = tower
                .clone()
                .oneshot(request(address, "busy/99"))
                .await
                .unwrap();
            assert_eq!(response.status(), 503);
        }
        assert_eq!(counts.requests.load(Ordering::SeqCst), 6);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// Dropping the caller cancels with either.
    #[tokio::test]
    async fn both_cancel_on_drop() {
        let (address, counts) = server().await;
        let tower = ServiceBuilder::new().concurrency_limit(1).service(client());
        let first = tower
            .clone()
            .oneshot(request(address, "500/200"))
            .await
            .unwrap();
        drop(first);
        let network = Network::default();
        let _play = network.play();
        let held = network.class(Priority::Visible).admit().await;
        {
            let class = network.class(Priority::Visible);
            let waiting = class.admit();
            tokio::pin!(waiting);
            assert!(futures::poll!(&mut waiting).is_pending());
            assert_eq!(network.load(), (1, 1));
        }
        assert_eq!(network.load(), (0, 1));
        drop(held);
        assert_eq!(network.load(), (0, 0));
        assert_eq!(counts.requests.load(Ordering::SeqCst), 1);
    }
}
