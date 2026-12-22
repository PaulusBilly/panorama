//! Loader timings against a full disk cache. Ignored; `spikes/image-bench/run.sh` runs it.
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use futures::StreamExt;

use super::*;

/// About half of what a full cache of card artwork holds.
const CACHED: usize = 1500;
/// A screen of cards, and how many the app loads at once.
const PAGE: usize = 12;
const AT_ONCE: usize = 6;

/// Milliseconds until each card of a page was ready, counted from the page's first request.
async fn page(loader: &ImageLoader, server: &server::Server, first: usize) -> Vec<f64> {
    let start = Instant::now();
    let mut ready: Vec<f64> = futures::stream::iter(first..first + PAGE)
        .map(|card| {
            let load = request(server, &format!("/card/{card}"), 896, 512);
            async move {
                let image = loader.load(load).await.unwrap();
                assert_eq!((image.width, image.height), (896, 504));
                start.elapsed().as_secs_f64() * 1e3
            }
        })
        .buffer_unordered(AT_ONCE)
        .collect()
        .await;
    ready.sort_by(f64::total_cmp);
    ready
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a measurement, not a check"]
async fn cold_and_warm_pages() {
    let art = PathBuf::from(std::env::var_os("PANORAMA_IMAGE_BENCH_ART").unwrap());
    let cards = std::fs::read_dir(art.join("cards")).unwrap().count();
    let server = server::Server::start().await;
    let bodies = (0..cards)
        .map(|card| std::fs::read(art.join(format!("cards/{card}.jpg"))).unwrap())
        .collect::<Vec<_>>();
    server.serve_cards(Arc::new(bodies));
    let dir = tempfile::tempdir().unwrap();
    let config = options(dir.path());
    for index in 0..CACHED {
        let url = ImageUrl::parse(&format!("https://example.test/{index}")).unwrap();
        let key = super::super::cache::Cache::key(&url);
        let folder = config.cache_dir.join(&key[..2]);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(key), [0; 64]).unwrap();
    }
    for label in ["cold", "warm"] {
        let (mut first, mut middle, mut last) = (vec![], vec![], vec![]);
        for run in 0..5 {
            let loader = server.loader(config.clone());
            let ready = page(&loader, &server, run * PAGE).await;
            first.push(ready[0]);
            middle.push(ready[PAGE / 2]);
            last.push(ready[PAGE - 1]);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        for times in [&mut first, &mut middle, &mut last] {
            times.sort_by(f64::total_cmp);
        }
        println!(
            "| {label} | {:.0} | {:.0} | {:.0} | {:.0} |",
            first[2], middle[2], last[2], last[4]
        );
        assert_eq!(server.requests(), 5 * PAGE);
    }
}
