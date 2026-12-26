use std::{fs, sync::Arc};

use futures::future::join_all;

use super::*;

fn files(root: &Path) -> Vec<std::path::PathBuf> {
    fs::read_dir(root)
        .unwrap()
        .flat_map(|entry| {
            let entry = entry.unwrap();
            fs::read_dir(entry.path())
                .unwrap()
                .map(|file| file.unwrap().path())
                .collect::<Vec<_>>()
        })
        .collect()
}

fn total(root: &Path) -> u64 {
    files(root)
        .iter()
        .map(|file| fs::metadata(file).unwrap().len())
        .sum()
}

fn path(config: &ImageLoaderOptions, load: &ImageRequest) -> std::path::PathBuf {
    let key = super::super::cache::Cache::key(&load.url);
    config.cache_dir.join(&key[..2]).join(key)
}

#[tokio::test]
async fn disk_hit_reuses_original_for_other_targets_and_offline_restart() {
    let server = server::Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let config = options(dir.path());
    let loader = server.loader(config.clone());
    let first = request(&server, "/png", 20, 20);
    assert_eq!(loader.load(first.clone()).await.unwrap().width, 20);
    let mut second = first.clone();
    second.target = ImageTarget {
        max_width: 60,
        max_height: 60,
    };
    assert_eq!(loader.load(second.clone()).await.unwrap().width, 60);
    assert_eq!(server.requests(), 1);
    assert_eq!(
        fs::read(path(&config, &first)).unwrap(),
        encoded(ImageFormat::Png, 80, 40)
    );
    drop(loader);
    drop(server);
    let loader = ImageLoader::new(config).unwrap();
    assert_eq!(loader.load(second).await.unwrap().width, 60);
}

#[tokio::test]
async fn budget_evicts_lru_touches_reads_and_rebuilds_on_restart() {
    let server = server::Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let size = encoded(ImageFormat::Png, 80, 40).len() as u64;
    let mut config = options(dir.path());
    config.max_disk_bytes = size * 3;
    let loader = server.loader(config.clone());
    let loads = (0..5)
        .map(|i| request(&server, &format!("/png/{i}"), 20, 20))
        .collect::<Vec<_>>();
    for load in &loads[..3] {
        loader.load(load.clone()).await.unwrap();
    }
    loader.load(loads[0].clone()).await.unwrap();
    drop(loader);
    let loader = server.loader(config.clone());
    assert_eq!(total(&config.cache_dir), size * 3);
    loader.load(loads[3].clone()).await.unwrap();
    assert!(path(&config, &loads[0]).exists());
    assert!(!path(&config, &loads[1]).exists());
    assert!(!path(&config, &loads[2]).exists());
    assert!(path(&config, &loads[3]).exists());
    assert!(total(&config.cache_dir) <= config.max_disk_bytes * 9 / 10);
    drop(loader);
    config.max_disk_bytes = size;
    server.loader(config.clone()).tidied();
    assert_eq!(total(&config.cache_dir), 0);
}

#[tokio::test]
async fn concurrent_loaders_share_budget_without_corrupting_files() {
    let server = server::Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = options(dir.path());
    config.max_disk_bytes = encoded(ImageFormat::Png, 80, 40).len() as u64 * 4;
    let first = Arc::new(server.loader(config.clone()));
    let second = Arc::new(server.loader(config.clone()));
    let tasks = (0..20).map(|i| {
        let loader = if i % 2 == 0 {
            Arc::clone(&first)
        } else {
            Arc::clone(&second)
        };
        let load = request(&server, &format!("/png/{i}"), 10, 10);
        tokio::spawn(async move { loader.load(load).await })
    });
    for result in join_all(tasks).await {
        assert!(result.unwrap().is_ok());
    }
    assert!(total(&config.cache_dir) <= config.max_disk_bytes);
    for file in files(&config.cache_dir) {
        assert!(super::super::decode::decode(&fs::read(file).unwrap()).is_ok());
    }
}

#[test]
fn eviction_keeps_an_insertion_newer_than_shared_reads() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = options(dir.path());
    config.max_disk_bytes = 200;
    let cache = super::super::cache::Cache::new(&config).unwrap();
    let a = "a".repeat(64);
    let b = "b".repeat(64);
    let c = "c".repeat(64);
    cache.insert(&a, &[0; 100], 0, 0).unwrap();
    cache.insert(&b, &[0; 100], 0, 0).unwrap();
    // Simulate another loader whose monotonic timestamps have overtaken wall time.
    let future = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    for key in [&a, &b] {
        fs::OpenOptions::new()
            .write(true)
            .open(config.cache_dir.join(&key[..2]).join(key))
            .unwrap()
            .set_modified(future)
            .unwrap();
    }
    cache.insert(&c, &[1; 100], 0, 0).unwrap();
    assert_eq!(cache.read(&c).unwrap().0, Some(vec![1; 100]));
    assert_eq!(total(&config.cache_dir), 100);
}

#[test]
fn additions_and_a_clear_by_another_loader_count_toward_the_budget() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = options(dir.path());
    config.max_disk_bytes = 300;
    let first = super::super::cache::Cache::new(&config).unwrap();
    let second = super::super::cache::Cache::new(&config).unwrap();
    let insert = |cache: &super::super::cache::Cache, name: char, epoch| {
        let key = name.to_string().repeat(64);
        cache.insert(&key, &[0; 100], epoch, 0).unwrap();
    };
    insert(&first, 'a', 0);
    insert(&second, 'b', 0);
    insert(&second, 'c', 0);
    assert_eq!(total(&config.cache_dir), 300);
    // `first` never saw b and c, yet adding a fourth has to make room.
    insert(&first, 'd', 0);
    assert_eq!(total(&config.cache_dir), 200);
    second.clear().unwrap();
    // Files `first` still remembers are gone, so all three fit.
    for name in ['a', 'b', 'c'] {
        insert(&first, name, 1);
    }
    assert_eq!(total(&config.cache_dir), 300);
}

#[tokio::test]
async fn corrupted_disk_hit_refetches_once_and_failed_refetch_stays_deleted() {
    let server = server::Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let config = options(dir.path());
    let loader = server.loader(config.clone());
    let load = request(&server, "/png", 20, 20);
    loader.load(load.clone()).await.unwrap();
    fs::write(path(&config, &load), b"truncated").unwrap();
    loader.load(load.clone()).await.unwrap();
    assert_eq!(server.requests(), 2);
    let unsupported = request(&server, "/unsupported", 20, 20);
    let file = path(&config, &unsupported);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"corrupt").unwrap();
    assert_eq!(
        loader.load(unsupported).await.unwrap_err(),
        ImageError::Unsupported
    );
    assert!(!file.exists());
    assert_eq!(server.requests(), 3);
}

#[tokio::test]
async fn clear_empties_cache_and_forces_a_new_download() {
    let server = server::Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let config = options(dir.path());
    let loader = server.loader(config.clone());
    let load = request(&server, "/png", 10, 10);
    loader.load(load.clone()).await.unwrap();
    loader.clear().await.unwrap();
    assert_eq!(fs::read_dir(&config.cache_dir).unwrap().count(), 0);
    loader.load(load).await.unwrap();
    assert_eq!(server.requests(), 2);
}

#[tokio::test]
async fn oversized_cache_entry_is_refetched_and_zero_budget_retains_nothing() {
    let server = server::Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = options(dir.path());
    config.max_body_bytes = 1024;
    let loader = server.loader(config.clone());
    let load = request(&server, "/png", 20, 20);
    loader.load(load.clone()).await.unwrap();
    fs::write(path(&config, &load), vec![0; 1025]).unwrap();
    loader.load(load.clone()).await.unwrap();
    assert_eq!(server.requests(), 2);
    drop(loader);
    config.max_disk_bytes = 0;
    let loader = server.loader(config.clone());
    loader.tidied();
    loader.load(load).await.unwrap();
    assert_eq!(total(&config.cache_dir), 0);
}

/// A full disk, or a folder that can no longer be written.
#[tokio::test]
async fn a_cache_that_cannot_be_written_still_shows_the_picture() {
    let server = server::Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let config = options(dir.path());
    let loader = server.loader(config.clone());
    loader.tidied();
    fs::remove_dir_all(&config.cache_dir).unwrap();
    fs::write(&config.cache_dir, b"in the way").unwrap();
    let load = request(&server, "/png", 10, 10);
    assert_eq!(loader.load(load.clone()).await.unwrap().width, 10);
    assert_eq!(loader.load(load).await.unwrap().width, 10);
    assert_eq!(server.requests(), 2);
}

#[test]
fn restart_removes_abandoned_temporary_files() {
    let dir = tempfile::tempdir().unwrap();
    let config = options(dir.path());
    fs::create_dir_all(config.cache_dir.join("ab")).unwrap();
    fs::write(config.cache_dir.join("ab/.tmp-1-1"), b"partial").unwrap();
    ImageLoader::new(config.clone()).unwrap().tidied();
    assert_eq!(files(&config.cache_dir).len(), 0);
}

#[test]
fn a_cache_works_before_it_has_counted_what_it_holds() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = options(dir.path());
    config.max_disk_bytes = 300;
    let open = || super::super::cache::Cache::new(&config).unwrap();
    let key = |name: &str| name.repeat(64);
    let last = open();
    for name in ["a", "b", "c"] {
        last.insert(&key(name), &[0; 100], 0, 0).unwrap();
    }
    drop(last);
    // Files added back to back are stamped a little ahead of the clock.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let cache = open();
    assert_eq!(cache.read(&key("a")).unwrap().0, Some(vec![0; 100]));
    // Files from the last run count toward the budget, and the one just read is the newest.
    cache.insert(&key("d"), &[0; 100], 0, 0).unwrap();
    assert_eq!(total(&config.cache_dir), 200);
    assert!(cache.contains(&key("a")).unwrap());
    assert!(cache.contains(&key("d")).unwrap());

    // A smaller budget than the last run's is met without anything being added.
    config.max_disk_bytes = 150;
    let cache = super::super::cache::Cache::new(&config).unwrap();
    assert_eq!(total(&config.cache_dir), 200);
    cache.tidy().unwrap();
    assert_eq!(total(&config.cache_dir), 100);
    assert!(cache.contains(&key("d")).unwrap());
}

#[test]
fn a_late_decode_failure_only_discards_the_original_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let config = options(dir.path());
    let cache = super::super::cache::Cache::new(&config).unwrap();
    let key = "a".repeat(64);
    let path = config.cache_dir.join("aa").join(&key);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let bad = vec![0; 8193];
    let mut replacement = bad.clone();
    replacement[8192] = 1;
    fs::write(&path, &replacement).unwrap();
    cache.discard(&key, &bad).unwrap();
    assert_eq!(fs::read(&path).unwrap(), replacement);
    cache.discard(&key, &replacement[..8192]).unwrap();
    assert!(path.exists());
    cache.discard(&key, &replacement).unwrap();
    assert!(!path.exists());
    cache.discard(&key, &bad).unwrap();
}

mod discard_properties {
    use proptest::prelude::*;

    use super::*;

    /// How what the decoder failed on differs from what is on disk now.
    #[derive(Clone, Debug)]
    enum Held {
        Same,
        Flipped(prop::sample::Index),
        Shorter(prop::sample::Index),
        Longer(Vec<u8>),
        Other(Vec<u8>),
    }

    /// Lengths around the 8192-byte pieces the comparison reads in.
    fn content() -> impl Strategy<Value = Vec<u8>> {
        prop_oneof![0usize..64, 8190usize..8196, 16382usize..16390]
            .prop_flat_map(|length| prop::collection::vec(any::<u8>(), length))
    }

    fn held() -> impl Strategy<Value = Held> {
        prop_oneof![
            2 => Just(Held::Same),
            3 => any::<prop::sample::Index>().prop_map(Held::Flipped),
            1 => any::<prop::sample::Index>().prop_map(Held::Shorter),
            1 => prop::collection::vec(any::<u8>(), 1..16).prop_map(Held::Longer),
            1 => content().prop_map(Held::Other),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 32,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Guards a late decode failure deleting the picture that has since replaced the bad
        /// one (0e45388af).
        #[test]
        fn a_cached_original_is_discarded_only_while_it_still_holds_those_bytes(
            stored in content(),
            held in held(),
        ) {
            let bytes = match held {
                Held::Same => stored.clone(),
                Held::Flipped(at) => {
                    let mut bytes = stored.clone();
                    if !bytes.is_empty() {
                        let at = at.index(bytes.len());
                        bytes[at] ^= 1;
                    }
                    bytes
                }
                Held::Shorter(to) => stored[..to.index(stored.len() + 1)].to_vec(),
                Held::Longer(tail) => [stored.clone(), tail].concat(),
                Held::Other(other) => other,
            };
            let dir = tempfile::tempdir().unwrap();
            let config = options(dir.path());
            let cache = super::super::super::cache::Cache::new(&config).unwrap();
            let key = "a".repeat(64);
            let path = config.cache_dir.join("aa").join(&key);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, &stored).unwrap();
            cache.discard(&key, &bytes).unwrap();
            prop_assert_eq!(fs::read(&path).ok(), (bytes != stored).then(|| stored.clone()));
            // Discarding what is already gone is not an error.
            cache.discard(&key, &bytes).unwrap();
        }
    }
}
