//! What waits for what when hosts are slow, silent or gone.
use std::{
    net::{SocketAddr, TcpListener},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures::future::join_all;

use super::*;
use crate::net::Priority;

/// Well under the time a silent host takes to fail, seven seconds.
const SOON: Duration = Duration::from_secs(5);

/// A host that takes connections and never says a word, for as long as the listener lives.
fn silent() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    (listener, address)
}

fn at(url: &str) -> ImageRequest {
    ImageRequest {
        url: ImageUrl::parse(url).unwrap(),
        target: ImageTarget {
            max_width: 40,
            max_height: 40,
        },
    }
}

fn start(
    loader: &ImageLoader,
    loads: impl IntoIterator<Item = ImageRequest>,
) -> Vec<tokio::task::JoinHandle<Result<DecodedImage, ImageError>>> {
    let start = |load| {
        let loader = loader.clone();
        tokio::spawn(async move { loader.load(load).await })
    };
    loads.into_iter().map(start).collect()
}

#[tokio::test]
async fn a_silent_host_holds_up_neither_pictures_on_disk_nor_other_hosts() {
    let server = server::Server::start().await;
    let (_listener, address) = silent();
    let dir = tempfile::tempdir().unwrap();
    let loader = server.loader_beside(&[("silent.example", address)], options(dir.path()));
    let on_disk = |n| request(&server, &format!("/disk/{n}"), 40, 40);
    for n in 0..12 {
        loader.load(on_disk(n)).await.unwrap();
    }
    let stuck = start(
        &loader,
        (0..40).map(|n| at(&format!("https://silent.example/{n}"))),
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    let others = (0..12).map(|n| request(&server, &format!("/new/{n}"), 40, 40));
    let loads = start(&loader, (0..12).map(on_disk).chain(others));
    let done = tokio::time::timeout(SOON, join_all(loads)).await;
    for image in done.expect("waited for the silent host") {
        image.unwrap().unwrap();
    }
    assert_eq!(server.requests(), 24);
    assert!(stuck.iter().all(|load| !load.is_finished()));
    stuck.iter().for_each(|load| load.abort());
}

/// Slow is not dead: a host that keeps a page waiting still gets every request, and one whose
/// pictures failed is asked again at once.
#[tokio::test]
async fn a_slow_host_is_never_written_off() {
    let server = server::Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let loader = server.loader(ImageLoaderOptions {
        timeout: Duration::from_millis(300),
        ..options(dir.path())
    });
    let slow = || (0..6).map(|n| request(&server, &format!("/slow/{n}"), 40, 40));
    for load in start(&loader, slow()) {
        assert_eq!(load.await.unwrap().unwrap_err(), ImageError::Timeout);
    }
    server.counts.release.add_permits(12);
    for load in start(&loader, slow()) {
        load.await.unwrap().unwrap();
    }
    assert_eq!(server.requests(), 12);
}

/// The app starts every picture of a page at once, so only the loader keeps them from all being
/// in memory together.
#[tokio::test]
async fn a_page_from_disk_is_read_a_few_pictures_at_a_time() {
    let server = server::Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let mut loader = server.loader(options(dir.path()));
    let (reading, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    loader.before_read({
        let most = Arc::clone(&most);
        Arc::new(move || {
            most.fetch_max(reading.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(10));
            reading.fetch_sub(1, Ordering::SeqCst);
        })
    });
    let page = || (0..40).map(|n| request(&server, &format!("/{n}"), 40, 40));
    // The second page scrolls away while its first pictures are being read.
    for load in start(&loader, page()) {
        load.await.unwrap().unwrap();
    }
    let gone = start(&loader, page());
    tokio::time::sleep(Duration::from_millis(5)).await;
    gone.iter().for_each(|load| load.abort());
    for load in start(&loader, page()) {
        load.await.unwrap().unwrap();
    }
    let most = most.load(Ordering::SeqCst);
    assert!((2..=6).contains(&most), "{most} at once");
}

#[tokio::test]
async fn what_the_user_opened_goes_before_the_page_it_was_on() {
    let server = server::Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let loader = server.loader(options(dir.path()));
    let page = start(
        &loader,
        (0..20).map(|n| request(&server, &format!("/slow/{n}"), 40, 40)),
    );
    server.wait_requests(6).await;
    let open = |path| loader.load_as(request(&server, path, 40, 40), Priority::Selected);
    let banner = tokio::time::timeout(SOON, open("/banner")).await;
    banner.expect("waited behind the page").unwrap();
    // One already waiting in line, such as a card's own picture, leaves it.
    let card = tokio::spawn({
        let (loader, load) = (loader.clone(), request(&server, "/slow/19", 40, 40));
        async move { loader.load_as(load, Priority::Selected).await }
    });
    tokio::time::timeout(SOON, server.wait_requests(8))
        .await
        .expect("stayed in line");
    server.counts.release.add_permits(20);
    card.await.unwrap().unwrap();
    for load in page {
        load.await.unwrap().unwrap();
    }
    assert_eq!(server.requests(), 21);
}
