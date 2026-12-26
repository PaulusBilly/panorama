//! Test equivalents from `tests/unit/media-cache.test.ts`.
use super::*;
use tempfile::{TempDir, tempdir};

async fn memory_cache() -> (TempDir, MediaCache) {
    let dir = tempdir().unwrap();
    let file = dir.path().join("not-a-directory");
    fs::write(&file, b"fixture").unwrap();
    let cache = MediaCache::open(MediaCacheOptions {
        directory: file,
        max_memory_bytes: super::super::proxy::CHUNK_BYTES,
        max_disk_bytes: 16384,
        reserve_free_bytes: 0,
    })
    .await
    .unwrap();
    lock(&cache.state).options.max_memory_bytes = 16;
    (dir, cache)
}
async fn disk_cache(reserve_free_bytes: u64) -> (TempDir, MediaCache) {
    let dir = tempdir().unwrap();
    let cache = MediaCache::open(MediaCacheOptions {
        directory: dir.path().to_owned(),
        max_memory_bytes: super::super::proxy::CHUNK_BYTES,
        max_disk_bytes: 20480,
        reserve_free_bytes,
    })
    .await
    .unwrap();
    lock(&cache.state).options.max_memory_bytes = 16384;
    (dir, cache)
}
#[tokio::test]
async fn no_disk_budget_keeps_everything_in_memory_and_writes_nothing() {
    let dir = tempdir().unwrap();
    let cache = MediaCache::open(MediaCacheOptions {
        directory: dir.path().to_owned(),
        max_memory_bytes: super::super::proxy::CHUNK_BYTES,
        max_disk_bytes: 0,
        reserve_free_bytes: 0,
    })
    .await
    .unwrap();
    for (key, byte) in [("a", 1), ("b", 2)] {
        cache.put(key, Bytes::from(vec![byte; 8])).await.unwrap();
    }
    assert_eq!(cache.get("a").await, Some(Bytes::from(vec![1; 8])));
    assert_eq!(cache.get("b").await, Some(Bytes::from(vec![2; 8])));
    assert!(!cache.on_disk());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}
#[tokio::test]
async fn reserves_memory_before_admission_and_evicts_unpinned_completed_entries() {
    let (_dir, cache) = memory_cache().await;
    let lease = cache.reserve("inflight", 16).unwrap().unwrap();
    assert_eq!(cache.reserve("overflow", 1), Ok(None));
    assert_eq!(cache.stats().reserved_bytes, 16);
    cache.release("inflight", lease);
    cache.put("a", Bytes::from(vec![1; 8])).await.unwrap();
    cache.put("b", Bytes::from(vec![2; 8])).await.unwrap();
    assert_eq!(cache.get("a").await, None);
    assert_eq!(cache.get("b").await, Some(Bytes::from(vec![2; 8])));
    assert!(cache.stats().memory_bytes + cache.stats().reserved_bytes <= 16);
}
#[tokio::test]
async fn preserves_reference_counted_pins_and_rejects_writes_under_pressure() {
    let (_dir, cache) = memory_cache().await;
    cache.put("a", Bytes::from(vec![0; 8])).await.unwrap();
    cache.pin("a");
    cache.pin("a");
    assert!(
        cache
            .put("b", Bytes::from(vec![0; 8]))
            .await
            .unwrap_err()
            .to_string()
            .contains("admission")
    );
    cache.unpin("a");
    assert_eq!(cache.reserve("pressure", 9), Ok(None));
    cache.unpin("a");
    let lease = cache.reserve("pressure", 9).unwrap().unwrap();
    cache.release("pressure", lease);
}
#[tokio::test]
async fn removes_a_retired_session_after_its_final_reader_releases_the_pin() {
    let (_dir, cache) = memory_cache().await;
    cache
        .put("session:a", Bytes::from(vec![0; 8]))
        .await
        .unwrap();
    cache.pin("session:a");
    cache.remove_session("session:").await;
    assert!(cache.has("session:a"));
    cache.unpin("session:a");
    cache.remove_session("session:").await;
    assert!(!cache.has("session:a"));
    assert_eq!(cache.stats().memory_bytes, 0);
    assert!(lock(&cache.state).retired.is_empty());
}
#[tokio::test]
async fn caps_allocated_disk_bytes_and_removes_only_its_owned_directory() {
    let (dir, cache) = disk_cache(0).await;
    fs::write(dir.path().join("foreign"), b"keep").unwrap();
    for index in 0..5 {
        cache
            .put(&index.to_string(), Bytes::from(vec![index as u8; 4096]))
            .await
            .unwrap();
        assert!(cache.stats().disk_bytes <= 20480);
    }
    cache.close().await;
    let names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["foreign"]);
}
#[tokio::test]
async fn keeps_validated_bytes_in_bounded_memory_when_its_disk_write_fails() {
    let (_dir, cache) = disk_cache(0).await;
    let owned = lock(&cache.state).disk.as_ref().unwrap().path.clone();
    fs::create_dir(owned.join(format!("{:x}", sha2::Sha256::digest(b"fallback")))).unwrap();
    cache
        .put("fallback", Bytes::from(vec![7; 4096]))
        .await
        .unwrap();
    assert_eq!(
        cache.get("fallback").await,
        Some(Bytes::from(vec![7; 4096]))
    );
    assert_eq!(
        cache.stats(),
        CacheStats {
            memory_bytes: 4096,
            disk_bytes: 4096,
            reserved_bytes: 0
        }
    );
}
/// The playback scheduler asks these from async tasks while it holds the session's own lock.
#[cfg(unix)]
#[tokio::test]
async fn a_slow_disk_never_holds_up_the_bookkeeping() {
    let (_dir, cache) = disk_cache(0).await;
    cache.put("a", Bytes::from(vec![1; 4096])).await.unwrap();
    let file = {
        let mut state = lock(&cache.state);
        assert!(state.trim(16384), "the chunk is only on disk now");
        state.entries["a"].file.clone().unwrap()
    };
    fs::remove_file(&file).unwrap();
    // Reading a pipe waits until someone writes to it, like a disk that takes its time.
    let made = std::process::Command::new("mkfifo").arg(&file).status();
    assert!(made.unwrap().success());
    let reading = tokio::spawn({
        let cache = cache.clone();
        async move { cache.get("a").await }
    });
    let mut pipe =
        tokio::task::spawn_blocking(move || fs::OpenOptions::new().write(true).open(file).unwrap())
            .await
            .unwrap();
    let (answered, answer) = std::sync::mpsc::channel();
    std::thread::spawn({
        let cache = cache.clone();
        move || {
            assert!(cache.has("a"));
            cache.pin("a");
            cache.unpin("a");
            let lease = cache.reserve("b", 4096).unwrap().unwrap();
            cache.release("b", lease);
            let _ = answered.send(());
        }
    });
    let answered = answer.recv_timeout(std::time::Duration::from_secs(5));
    std::io::Write::write_all(&mut pipe, &[2; 4096]).unwrap();
    drop(pipe);
    assert_eq!(reading.await.unwrap(), Some(Bytes::from(vec![2; 4096])));
    assert!(answered.is_ok(), "the bookkeeping waited for the disk");
}
#[tokio::test]
async fn a_session_removed_or_closed_leaves_no_file_behind() {
    let (_dir, cache) = disk_cache(0).await;
    let owned = lock(&cache.state).disk.as_ref().unwrap().path.clone();
    let chunks = || fs::read_dir(&owned).unwrap().count() - 1;
    cache.pin("one:a");
    cache.put("one:a", Bytes::from(vec![1; 8])).await.unwrap();
    cache.put("two:a", Bytes::from(vec![2; 8])).await.unwrap();
    assert_eq!(chunks(), 2);
    cache.remove_session("two:").await;
    cache.remove_session("one:").await;
    assert_eq!(chunks(), 1, "the pinned chunk is still being read");
    assert!(cache.put("one:b", Bytes::from(vec![1; 8])).await.is_err());
    cache.unpin("one:a");
    assert_eq!(chunks(), 0);
    assert_eq!(cache.stats().disk_bytes, 4096);
    cache.close().await;
    assert!(!owned.exists());
}
#[tokio::test]
async fn preserves_the_free_space_reserve_without_losing_foreground_bytes() {
    let (_dir, cache) = disk_cache(super::super::range::MAX_SAFE_INTEGER).await;
    cache
        .put("foreground", Bytes::from(vec![3; 4096]))
        .await
        .unwrap();
    assert_eq!(
        cache.get("foreground").await,
        Some(Bytes::from(vec![3; 4096]))
    );
    assert_eq!(cache.stats().disk_bytes, 4096);
    assert_eq!(cache.stats().reserved_bytes, 0);
}
#[tokio::test]
async fn cleans_stale_owners_and_preserves_live_owners_foreign_files_and_symlinks() {
    let dir = tempdir().unwrap();
    let stale = dir.path().join("owner-99999-abcdef-old");
    fs::create_dir(&stale).unwrap();
    fs::write(stale.join("owner.lock"), []).unwrap();
    fs::write(stale.join("chunk"), b"old").unwrap();
    let foreign = dir.path().join("foreign");
    fs::write(&foreign, b"keep").unwrap();
    let unrelated = dir.path().join("unrelated-directory");
    fs::create_dir(&unrelated).unwrap();
    let owner_file = dir.path().join("owner-99999-abcdef-file");
    fs::write(&owner_file, b"keep").unwrap();
    #[cfg(unix)]
    let linked = {
        let linked = dir.path().join("owner-99999-abcdef-link");
        std::os::unix::fs::symlink(&unrelated, &linked).unwrap();
        linked
    };
    let options = MediaCacheOptions {
        directory: dir.path().to_owned(),
        max_memory_bytes: super::super::proxy::CHUNK_BYTES,
        max_disk_bytes: 20480,
        reserve_free_bytes: 0,
    };
    let first = MediaCache::open(options.clone()).await.unwrap();
    let live = lock(&first.state).disk.as_ref().unwrap().path.clone();
    let second = MediaCache::open(options).await.unwrap();
    assert!(!stale.exists());
    assert!(live.exists());
    assert!(foreign.exists());
    assert!(unrelated.exists());
    assert!(owner_file.exists());
    #[cfg(unix)]
    assert!(linked.exists());
    second.close().await;
    assert!(live.exists());
    first.close().await;
    assert!(!live.exists());
}
/// What an app killed while deleting its folder leaves behind.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_left_half_deleted_goes_once_no_owner_can_be_setting_it_up() {
    let dir = tempdir().unwrap();
    let folder = |name: &str| {
        let path = dir.path().join(name);
        fs::create_dir(&path).unwrap();
        fs::write(path.join("chunk"), b"old").unwrap();
        path
    };
    let (left, new) = (
        folder("owner-99999-abcdef-left"),
        folder("owner-99999-abcdef-new"),
    );
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 60 * 60);
    fs::File::open(&left)
        .unwrap()
        .set_modified(long_ago)
        .unwrap();
    let cache = MediaCache::open(MediaCacheOptions {
        directory: dir.path().to_owned(),
        max_memory_bytes: super::super::proxy::CHUNK_BYTES,
        max_disk_bytes: 20480,
        reserve_free_bytes: 0,
    })
    .await
    .unwrap();
    assert!(!left.exists());
    assert!(new.exists());
    cache.close().await;
}
#[tokio::test]
async fn close_rejects_admission_and_lru_disk_reads_recover_missing_files() {
    let (_dir, cache) = disk_cache(0).await;
    lock(&cache.state).options.max_disk_bytes = 32768;
    cache.put("a", Bytes::from(vec![1; 4096])).await.unwrap();
    cache.put("b", Bytes::from(vec![2; 8192])).await.unwrap();
    assert_eq!(cache.get("a").await, Some(Bytes::from(vec![1; 4096])));
    if let Some(file) = lock(&cache.state)
        .entries
        .get("a")
        .and_then(|entry| entry.file.clone())
    {
        fs::remove_file(file).unwrap();
    }
    assert_eq!(cache.get("a").await, None);
    assert!(!cache.has("a"));
    cache.close().await;
    assert_eq!(cache.reserve("new", 1), Err(MediaError::Closed));
    assert!(cache.put("new", Bytes::from_static(b"x")).await.is_err());
    assert_eq!(cache.get("a").await, None);
    assert_eq!(cache.stats(), CacheStats::default());
}

use sha2::Digest;

#[tokio::test]
async fn disk_allocation_rejects_insufficient_free_space_even_without_reserve() {
    let (_dir, cache) = disk_cache(0).await;
    let state = lock(&cache.state);
    let disk = state.disk.as_ref().unwrap();
    assert_eq!(disk.allocation(u64::MAX / 2, 0), None);
}

use proptest::prelude::*;

const KEYS: [&str; 4] = ["a", "b", "c", "d"];
const BUDGET: u64 = 16;

#[derive(Clone, Debug)]
enum Op {
    Reserve(usize, u64),
    /// Releases any reservation ever granted, so most of these are stale.
    Release(prop::sample::Index),
    Put(usize, usize),
    Pin(usize),
    Unpin(usize),
    Get(usize),
}

fn op() -> impl Strategy<Value = Op> {
    let key = || 0..KEYS.len();
    prop_oneof![
        3 => (key(), 0..=BUDGET + 2).prop_map(|(key, bytes)| Op::Reserve(key, bytes)),
        3 => any::<prop::sample::Index>().prop_map(Op::Release),
        4 => (key(), 1usize..=8).prop_map(|(key, length)| Op::Put(key, length)),
        2 => key().prop_map(Op::Pin),
        1 => key().prop_map(Op::Unpin),
        2 => key().prop_map(Op::Get),
    ]
}

async fn play_cache(on_disk: bool, ops: Vec<Op>) -> Result<(), TestCaseError> {
    let (_dir, cache) = if on_disk {
        disk_cache(0).await
    } else {
        memory_cache().await
    };
    lock(&cache.state).options.max_memory_bytes = BUDGET;
    // Each grant as (key, lease, bytes); `holder` names the grant that now holds each key.
    let mut grants: Vec<(usize, u64, u64)> = Vec::new();
    let mut holder: [Option<usize>; KEYS.len()] = Default::default();
    let mut pins = [0usize; KEYS.len()];
    // What a read of each key may return: the bytes of a put that may have made the entry.
    let mut written: [Vec<Bytes>; KEYS.len()] = Default::default();
    for (step, op) in ops.into_iter().enumerate() {
        let held: Vec<bool> = (0..KEYS.len())
            .map(|key| pins[key] > 0 && cache.has(KEYS[key]))
            .collect();
        match op {
            Op::Reserve(key, bytes) => match cache.reserve(KEYS[key], bytes) {
                Ok(Some(lease)) => {
                    prop_assert!(holder[key].is_none(), "{} was reserved twice", KEYS[key]);
                    holder[key] = Some(grants.len());
                    grants.push((key, lease, bytes));
                }
                Ok(None) => {}
                Err(error) => {
                    prop_assert!(bytes > BUDGET, "{error} reserving {bytes} bytes");
                }
            },
            Op::Release(index) if !grants.is_empty() => {
                let grant = index.index(grants.len());
                let (key, lease, _) = grants[grant];
                let before = cache.stats();
                cache.release(KEYS[key], lease);
                if holder[key] == Some(grant) {
                    holder[key] = None;
                } else {
                    prop_assert_eq!(cache.stats(), before, "a stale release changed the cache");
                }
            }
            Op::Release(_) => {}
            Op::Put(key, length) => {
                let data = Bytes::from(vec![step as u8; length]);
                let had = cache.has(KEYS[key]);
                if cache.put(KEYS[key], data.clone()).await.is_ok() {
                    if !had {
                        written[key].clear();
                    }
                    written[key].push(data);
                }
            }
            Op::Pin(key) => {
                cache.pin(KEYS[key]);
                pins[key] += 1;
            }
            Op::Unpin(key) => {
                cache.unpin(KEYS[key]);
                pins[key] = pins[key].saturating_sub(1);
            }
            Op::Get(key) => {
                let read = cache.get(KEYS[key]).await;
                if let Some(data) = read {
                    prop_assert!(
                        written[key].contains(&data),
                        "wrong bytes for {}",
                        KEYS[key]
                    );
                    written[key] = vec![data];
                }
            }
        }
        let stats = cache.stats();
        let reserved: u64 = holder.iter().flatten().map(|&grant| grants[grant].2).sum();
        prop_assert_eq!(stats.reserved_bytes, reserved);
        prop_assert!(
            stats.memory_bytes + stats.reserved_bytes <= BUDGET,
            "{stats:?}"
        );
        prop_assert!(stats.disk_bytes <= 20480, "{stats:?}");
        for key in 0..KEYS.len() {
            if held[key] && pins[key] > 0 {
                prop_assert!(cache.has(KEYS[key]), "pinned {} was evicted", KEYS[key]);
                if !on_disk {
                    prop_assert!(cache.get(KEYS[key]).await.is_some());
                }
            }
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        cases: 32,
        ..ProptestConfig::default()
    })]

    /// Guards a reused lease id letting an old chunk free its replacement's reservation
    /// (0e45388af).
    #[test]
    fn any_use_of_the_cache_stays_in_budget_and_keeps_every_reservation_its_own(
        on_disk in any::<bool>(),
        ops in prop::collection::vec(op(), 1..60),
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(play_cache(on_disk, ops))?;
    }
}
