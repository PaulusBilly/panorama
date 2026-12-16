use super::{DiskError, TorrentError, directory::OwnedDir, lock};
use fs4::fs_std::FileExt;
use librqbit::{
    ManagedTorrentShared, TorrentMetadata,
    storage::{StorageFactory, StorageFactoryExt, TorrentStorage},
};
use std::{
    collections::HashMap,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub(super) const BLOCK: u64 = 64 * 1024;
const RESERVE_FREE_BYTES: u64 = 1 << 30;

pub(super) struct Budget {
    pub used: u64,
    pub limit: u64,
    pub granularity: u64,
    #[cfg(test)]
    pub free_override: Option<u64>,
}

impl Budget {
    pub fn new(path: &Path, limit: u64) -> Result<Arc<Mutex<Self>>, TorrentError> {
        let stats = fs4::statvfs(path).map_err(TorrentError::from)?;
        Ok(Arc::new(Mutex::new(Self {
            used: 0,
            limit,
            granularity: stats.allocation_granularity().max(1),
            #[cfg(test)]
            free_override: None,
        })))
    }

    pub fn block_charge(&self) -> u64 {
        BLOCK
            .div_ceil(self.granularity)
            .saturating_mul(self.granularity)
    }

    pub fn available(&self, path: &Path, bytes: u64) -> Result<(), TorrentError> {
        #[cfg(test)]
        let free = self
            .free_override
            .map(Ok)
            .unwrap_or_else(|| fs4::available_space(path));
        #[cfg(not(test))]
        let free = fs4::available_space(path);
        if free
            .map_err(TorrentError::from)?
            .saturating_sub(RESERVE_FREE_BYTES)
            < bytes
        {
            return Err(TorrentError::Disk(DiskError::Full));
        }
        Ok(())
    }
}

struct Blocks {
    files: HashMap<(usize, u64), u64>,
    allocated: u64,
    retired: bool,
}

pub(super) struct Cache {
    pub path: PathBuf,
    pub budget: Arc<Mutex<Budget>>,
    blocks: Mutex<Blocks>,
    pub error: Mutex<Option<TorrentError>>,
    owner: OwnedDir,
}

impl Cache {
    #[cfg(test)]
    pub fn new(path: PathBuf, budget: Arc<Mutex<Budget>>) -> Result<Arc<Self>, TorrentError> {
        Ok(Self::in_directory(OwnedDir::create(&path)?, budget))
    }

    pub fn in_directory(owner: OwnedDir, budget: Arc<Mutex<Budget>>) -> Arc<Self> {
        Arc::new(Self {
            path: owner.path.clone(),
            owner,
            budget,
            blocks: Mutex::new(Blocks {
                files: HashMap::new(),
                allocated: 0,
                retired: false,
            }),
            error: Mutex::new(None),
        })
    }

    pub fn exhausted_for(&self, files: &[(usize, u64)]) -> bool {
        let blocks = lock(&self.blocks);
        let budget = lock(&self.budget);
        budget.limit.saturating_sub(budget.used) < budget.block_charge()
            && files.iter().any(|(index, size)| {
                let allocated = blocks
                    .files
                    .keys()
                    .filter(|(file, _)| file == index)
                    .count() as u64;
                allocated < size.div_ceil(BLOCK)
            })
    }

    /// Stops the cache and deletes its blocks. The budget is given back even when deleting
    /// fails: holding it would leave every later torrent short of room with the disk free,
    /// and the next launch sweeps what this one left.
    pub fn retire(&self) -> Result<(), TorrentError> {
        let mut blocks = lock(&self.blocks);
        blocks.retired = true;
        blocks.files.clear();
        let removed = self.owner.remove();
        let mut budget = lock(&self.budget);
        budget.used = budget.used.saturating_sub(blocks.allocated);
        blocks.allocated = 0;
        removed
    }

    fn read(&self, file: usize, mut offset: u64, mut buf: &mut [u8]) -> std::io::Result<()> {
        let blocks = lock(&self.blocks);
        while !buf.is_empty() {
            let key = (file, offset / BLOCK);
            if !blocks.files.contains_key(&key) {
                return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
            }
            let mut chunk = self.owner.with(|dir| {
                dir.open(format!("{}-{}", key.0, key.1))
                    .map(|file| file.into_std())
            })?;
            let within = offset % BLOCK;
            let count = buf.len().min((BLOCK - within) as usize);
            chunk.seek(SeekFrom::Start(within))?;
            chunk.read_exact(&mut buf[..count])?;
            buf = &mut buf[count..];
            offset += count as u64;
        }
        Ok(())
    }

    fn write(&self, file: usize, mut offset: u64, mut buf: &[u8]) -> Result<(), TorrentError> {
        let mut blocks = lock(&self.blocks);
        let mut budget = lock(&self.budget);
        if blocks.retired || lock(&self.error).is_some() {
            return Err(TorrentError::Cancelled);
        }
        while !buf.is_empty() {
            let key = (file, offset / BLOCK);
            if let std::collections::hash_map::Entry::Vacant(entry) = blocks.files.entry(key) {
                let charge = budget.block_charge();
                if charge > budget.limit.saturating_sub(budget.used) {
                    return Err(TorrentError::Disk(DiskError::Full));
                }
                budget.available(&self.path, charge)?;
                let path = format!("{}-{}", key.0, key.1);
                let result = (|| {
                    let chunk = self.owner.with(|dir| {
                        dir.open_with(
                            &path,
                            cap_std::fs::OpenOptions::new()
                                .create_new(true)
                                .read(true)
                                .write(true),
                        )
                        .map(|file| file.into_std())
                    })?;
                    chunk.allocate(charge)?;
                    chunk.set_len(BLOCK)?;
                    let mut actual = chunk.allocated_size()?;
                    // APFS can grant only part of a contiguous reservation. Materialize the
                    // new, empty block before checking its physical size again.
                    #[cfg(target_os = "macos")]
                    if actual < charge {
                        (&chunk).write_all(&[0; BLOCK as usize])?;
                    }
                    if actual != charge {
                        chunk.sync_all()?;
                        actual = chunk.allocated_size()?;
                    }
                    if actual != charge {
                        return Err(std::io::Error::from(std::io::ErrorKind::StorageFull));
                    }
                    Ok::<_, std::io::Error>(actual)
                })();
                let actual = match result {
                    Ok(result) => result,
                    Err(error) => {
                        let _ = self.owner.with(|dir| dir.remove_file(&path));
                        return Err(error.into());
                    }
                };
                budget.used += actual;
                entry.insert(actual);
                blocks.allocated += actual;
            }
            let within = offset % BLOCK;
            let count = buf.len().min((BLOCK - within) as usize);
            let mut chunk = self.owner.with(|dir| {
                dir.open_with(
                    format!("{}-{}", key.0, key.1),
                    cap_std::fs::OpenOptions::new().read(true).write(true),
                )
                .map(|file| file.into_std())
            })?;
            chunk.seek(SeekFrom::Start(within))?;
            chunk.write_all(&buf[..count])?;
            buf = &buf[count..];
            offset = offset
                .checked_add(count as u64)
                .ok_or(TorrentError::Engine)?;
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct Factory(pub Arc<Cache>);
/// One handle on a torrent's cache. librqbit takes the storage over whenever it pauses or
/// resumes a torrent, while peers may still be delivering chunks through the old handle, so
/// every handle stays usable: a write that arrives late lands in the cache instead of failing
/// as a disk error, which librqbit treats as fatal and which stalled the stream for good.
/// Only [`Cache::retire`] stops writes.
pub(super) struct Storage(Arc<Cache>);

impl Storage {
    fn cache(&self) -> anyhow::Result<Arc<Cache>> {
        Ok(self.0.clone())
    }
}

impl StorageFactory for Factory {
    type Storage = Storage;
    fn create(&self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> anyhow::Result<Storage> {
        Ok(Storage(self.0.clone()))
    }
    fn clone_box(&self) -> librqbit::storage::BoxStorageFactory {
        self.clone().boxed()
    }
}

impl TorrentStorage for Storage {
    fn init(&mut self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> anyhow::Result<()> {
        Ok(())
    }
    fn pread_exact(&self, file: usize, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
        self.cache()?.read(file, offset, buf)?;
        Ok(())
    }
    fn pwrite_all(&self, file: usize, offset: u64, buf: &[u8]) -> anyhow::Result<()> {
        let cache = self.cache()?;
        let result = cache.write(file, offset, buf);
        if let Err(error) = result {
            lock(&cache.error).get_or_insert(error);
        }
        result.map_err(Into::into)
    }
    fn remove_file(&self, _: usize, _: &Path) -> anyhow::Result<()> {
        Ok(())
    }
    fn remove_directory_if_empty(&self, _: &Path) -> anyhow::Result<()> {
        Ok(())
    }
    fn ensure_file_length(&self, _: usize, _: u64) -> anyhow::Result<()> {
        Ok(())
    }
    fn take(&self) -> anyhow::Result<Box<dyn TorrentStorage>> {
        Ok(Box::new(Self(self.0.clone())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    #[test]
    fn allocated_cap_sparse_offsets_overwrites_and_retirement() {
        let dir = tempfile::tempdir().unwrap();
        let budget = Budget::new(dir.path(), BLOCK * 2).unwrap();
        let cache = Cache::new(dir.path().join("one"), budget.clone()).unwrap();
        cache.write(0, 1 << 40, &[1; 100]).unwrap();
        cache.write(0, 1 << 40, &[2; 100]).unwrap();
        let mut buf = [0; 100];
        cache.read(0, 1 << 40, &mut buf).unwrap();
        assert_eq!(buf, [2; 100]);
        cache.write(0, 0, &[3]).unwrap();
        assert_eq!(
            cache.write(0, BLOCK, &[4]),
            Err(TorrentError::Disk(DiskError::Full))
        );
        let actual: u64 = fs::read_dir(&cache.path)
            .unwrap()
            .map(|entry| {
                File::open(entry.unwrap().path())
                    .unwrap()
                    .allocated_size()
                    .unwrap()
            })
            .sum();
        assert_eq!(actual, lock(&budget).used);
        assert!(actual <= BLOCK * 2);
        cache.retire().unwrap();
        assert_eq!(lock(&budget).used, 0);
        assert!(cache.write(0, 0, &[1]).is_err());
    }

    #[test]
    fn new_blocks_remain_zero_filled_and_charged_at_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let budget = Budget::new(dir.path(), BLOCK * 32).unwrap();
        let cache = Cache::new(dir.path().join("partial"), budget.clone()).unwrap();
        for index in 0..32 {
            cache.write(0, index * BLOCK + 17, &[1]).unwrap();
        }
        assert_eq!(lock(&budget).used, BLOCK * 32);
        let mut bytes = vec![255; BLOCK as usize];
        cache.read(0, BLOCK * 31, &mut bytes).unwrap();
        assert_eq!(bytes[17], 1);
        bytes[17] = 0;
        assert!(bytes.iter().all(|byte| *byte == 0));
        assert_eq!(
            cache.write(0, BLOCK * 32, &[1]),
            Err(TorrentError::Disk(DiskError::Full))
        );
    }

    #[test]
    fn unlimited_cache_still_leaves_a_gib_free() {
        let dir = tempfile::tempdir().unwrap();
        let budget = Budget::new(dir.path(), u64::MAX).unwrap();
        let mut budget = lock(&budget);
        budget.free_override = Some(RESERVE_FREE_BYTES + BLOCK);
        assert_eq!(budget.available(dir.path(), BLOCK), Ok(()));
        assert_eq!(
            budget.available(dir.path(), BLOCK + 1),
            Err(TorrentError::Disk(DiskError::Full))
        );
    }

    /// Fills a cache on the volume `PANORAMA_CACHE_PROBE_DIR` names, the way a torrent writes
    /// pieces, and reports what each block physically took. Run on demand against real
    /// volumes: `PANORAMA_CACHE_PROBE_DIR=/Volumes/X cargo test -p panorama-core
    /// cache_probe -- --ignored --nocapture`.
    #[test]
    #[ignore = "a probe of a real volume, not a check"]
    fn cache_probe() {
        let root = PathBuf::from(std::env::var("PANORAMA_CACHE_PROBE_DIR").unwrap());
        let dir = tempfile::tempdir_in(&root).unwrap();
        let budget = Budget::new(dir.path(), BLOCK * 256).unwrap();
        let granularity = lock(&budget).granularity;
        let cache = Cache::new(dir.path().join("probe"), budget.clone()).unwrap();
        let piece = vec![7u8; 16 * 1024];
        let mut written = 0u64;
        let outcome = (|| {
            for index in 0..256u64 {
                for part in 0..4u64 {
                    cache.write(0, index * BLOCK + part * 16 * 1024, &piece)?;
                }
                written += 1;
            }
            Ok::<_, TorrentError>(())
        })();
        let sizes: std::collections::BTreeMap<u64, usize> = fs::read_dir(&cache.path)
            .unwrap()
            .map(|entry| {
                File::open(entry.unwrap().path())
                    .unwrap()
                    .allocated_size()
                    .unwrap()
            })
            .fold(Default::default(), |mut sizes, size| {
                *sizes.entry(size).or_default() += 1;
                sizes
            });
        println!(
            "granularity {granularity}, charge {}, blocks written {written}/256, outcome {outcome:?}, physical sizes {sizes:?}",
            lock(&budget).block_charge()
        );
        cache.retire().unwrap();
    }

    #[test]
    fn a_chunk_arriving_after_a_pause_still_lands_in_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let budget = Budget::new(dir.path(), BLOCK * 4).unwrap();
        let cache = Cache::new(dir.path().join("one"), budget).unwrap();
        let before = Storage(cache.clone());
        // Pausing hands the storage over; a peer's chunk still comes through the old handle.
        let after = before.take().unwrap();
        before.pwrite_all(0, 0, &[7; 16]).unwrap();
        let mut read = [0; 16];
        after.pread_exact(0, 0, &mut read).unwrap();
        assert_eq!(read, [7; 16]);
        assert_eq!(lock(&cache.error).clone(), None);
        // Deleting the cache is what stops writes, through every handle.
        cache.retire().unwrap();
        assert!(before.pwrite_all(0, BLOCK, &[1]).is_err());
        assert!(after.pwrite_all(0, BLOCK, &[1]).is_err());
    }

    #[test]
    fn a_cache_that_cannot_be_deleted_still_gives_its_budget_back() {
        let dir = tempfile::tempdir().unwrap();
        let budget = Budget::new(dir.path(), BLOCK * 4).unwrap();
        let cache = Cache::new(dir.path().join("one"), budget.clone()).unwrap();
        cache.write(0, 0, &[1]).unwrap();
        assert_eq!(lock(&budget).used, BLOCK);
        #[cfg(not(windows))]
        {
            fs::rename(&cache.path, dir.path().join("moved")).unwrap();
            fs::create_dir(&cache.path).unwrap();
        }
        // Windows denies the rename while the directory is open. Block deletion instead.
        #[cfg(windows)]
        let _locked = {
            use std::os::windows::fs::OpenOptionsExt;
            File::options()
                .read(true)
                .share_mode(0)
                .open(cache.path.join("0-0"))
                .unwrap()
        };
        assert!(cache.retire().is_err());
        assert_eq!(lock(&budget).used, 0);
        let next = Cache::new(dir.path().join("two"), budget.clone()).unwrap();
        for index in 0..4 {
            next.write(0, index * BLOCK, &[1]).unwrap();
        }
    }

    #[test]
    fn free_space_failure_does_not_allocate() {
        let dir = tempfile::tempdir().unwrap();
        let budget = Budget::new(dir.path(), BLOCK).unwrap();
        lock(&budget).free_override = Some(0);
        let cache = Cache::new(dir.path().join("one"), budget.clone()).unwrap();
        assert_eq!(
            cache.write(0, 0, &[1]),
            Err(TorrentError::Disk(DiskError::Full))
        );
        assert_eq!(lock(&budget).used, 0);
        assert_eq!(fs::read_dir(&cache.path).unwrap().count(), 0);
    }

    use proptest::prelude::*;

    #[derive(Clone, Debug)]
    struct Span {
        file: usize,
        offset: u64,
        len: usize,
    }

    #[derive(Clone, Debug)]
    enum Op {
        Write(prop::sample::Index, Span, u8),
        Read(prop::sample::Index, Span),
        /// librqbit takes the storage over, as it does on every pause and resume.
        Take(prop::sample::Index),
        Retire(prop::sample::Index, bool),
    }

    fn span() -> impl Strategy<Value = Span> {
        let block = prop_oneof![4 => 0u64..4, 1 => Just(1u64 << 30)];
        let within = prop_oneof![Just(0), Just(BLOCK - 1), 0..BLOCK];
        let len = prop_oneof![3 => 1usize..64, 1 => 1usize..=BLOCK as usize + 64];
        (0usize..2, block, within, len).prop_map(|(file, block, within, len)| Span {
            file,
            offset: block * BLOCK + within,
            len,
        })
    }

    fn op() -> impl Strategy<Value = Op> {
        let index = any::<prop::sample::Index>;
        prop_oneof![
            6 => (index(), span(), any::<u8>()).prop_map(|(at, span, fill)| Op::Write(at, span, fill)),
            3 => (index(), span()).prop_map(|(at, span)| Op::Read(at, span)),
            1 => index().prop_map(Op::Take),
            1 => (index(), any::<bool>()).prop_map(|(at, fails)| Op::Retire(at, fails)),
        ]
    }

    #[derive(Default)]
    struct Model {
        blocks: HashMap<(usize, u64), Vec<u8>>,
        /// `Some` once retired, saying whether deleting the files failed.
        retired: Option<bool>,
        failed: bool,
    }

    /// The pieces of `span` that fall in one block each: block, start within it, range in the span.
    fn pieces(span: &Span) -> Vec<((usize, u64), usize, std::ops::Range<usize>)> {
        let mut pieces = Vec::new();
        let mut done = 0;
        while done < span.len {
            let offset = span.offset + done as u64;
            let within = (offset % BLOCK) as usize;
            let count = (span.len - done).min(BLOCK as usize - within);
            pieces.push(((span.file, offset / BLOCK), within, done..done + count));
            done += count;
        }
        pieces
    }

    impl Model {
        fn read(&self, span: &Span) -> Option<Vec<u8>> {
            let mut bytes = Vec::with_capacity(span.len);
            for (key, within, range) in pieces(span) {
                bytes.extend_from_slice(&self.blocks.get(&key)?[within..within + range.len()]);
            }
            Some(bytes)
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            cases: 32,
            ..ProptestConfig::default()
        })]

        /// Guards storage handles outliving a pause and the budget coming back from a cache
        /// that cannot be deleted (b9a532614, e3ff2de7c).
        #[test]
        fn caches_sharing_a_budget_keep_it_exact_and_their_bytes_intact(
            count in 2usize..=3,
            room in 1u64..=6,
            spare in 0..BLOCK,
            ops in prop::collection::vec(op(), 1..40),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let limit = room * BLOCK + spare;
            let budget = Budget::new(dir.path(), limit).unwrap();
            lock(&budget).free_override = Some(u64::MAX);
            let charge = lock(&budget).block_charge();
            let caches: Vec<_> = (0..count)
                .map(|i| Cache::new(dir.path().join(i.to_string()), budget.clone()).unwrap())
                .collect();
            let mut models: Vec<Model> = (0..count).map(|_| Model::default()).collect();
            let mut handles: Vec<(usize, Box<dyn TorrentStorage>)> = caches
                .iter()
                .enumerate()
                .map(|(i, cache)| (i, Box::new(Storage(cache.clone())) as Box<dyn TorrentStorage>))
                .collect();

            for op in ops {
                match op {
                    Op::Write(at, span, fill) => {
                        let (cache, handle) = &handles[at.index(handles.len())];
                        let data: Vec<u8> =
                            (0..span.len).map(|i| fill.wrapping_add((i % 251) as u8)).collect();
                        let mut used: u64 =
                            models.iter().map(|m| m.blocks.len() as u64 * charge).sum();
                        let model = &mut models[*cache];
                        let expected = if model.retired.is_some() || model.failed {
                            Err(TorrentError::Cancelled)
                        } else {
                            pieces(&span).into_iter().try_for_each(|(key, within, range)| {
                                if !model.blocks.contains_key(&key) {
                                    if used + charge > limit {
                                        return Err(TorrentError::Disk(DiskError::Full));
                                    }
                                    used += charge;
                                }
                                let block = model
                                    .blocks
                                    .entry(key)
                                    .or_insert_with(|| vec![0; BLOCK as usize]);
                                block[within..within + range.len()].copy_from_slice(&data[range]);
                                Ok(())
                            })
                        };
                        model.failed |= expected.is_err();
                        let written = handle
                            .pwrite_all(span.file, span.offset, &data)
                            .map_err(|error| error.downcast::<TorrentError>().unwrap());
                        prop_assert_eq!(written, expected, "write {:?} to cache {}", span, cache);
                    }
                    Op::Read(at, span) => {
                        let (cache, handle) = &handles[at.index(handles.len())];
                        let mut bytes = vec![0xaa; span.len];
                        let read = handle.pread_exact(span.file, span.offset, &mut bytes);
                        match models[*cache].read(&span) {
                            Some(expected) => {
                                prop_assert!(read.is_ok(), "read {span:?}: {read:?}");
                                prop_assert!(bytes == expected, "wrong bytes at {span:?}");
                            }
                            None => {
                                let error = read.err();
                                let kind = error
                                    .as_ref()
                                    .and_then(|error| error.downcast_ref::<std::io::Error>())
                                    .map(std::io::Error::kind);
                                prop_assert_eq!(kind, Some(std::io::ErrorKind::UnexpectedEof));
                            }
                        }
                    }
                    Op::Take(at) => {
                        let (cache, handle) = &handles[at.index(handles.len())];
                        let taken = (*cache, handle.take().unwrap());
                        handles.push(taken);
                    }
                    Op::Retire(at, fails) => {
                        let i = at.index(count);
                        let (cache, model) = (&caches[i], &mut models[i]);
                        // Swapping the directory out makes deletion fail. Windows refuses the
                        // swap while the directory is open, so only the Unix runs cover it.
                        let fails = *model.retired.get_or_insert_with(|| {
                            let fails = fails && cfg!(not(windows));
                            if fails {
                                fs::rename(&cache.path, dir.path().join(format!("moved-{i}")))
                                    .unwrap();
                                fs::create_dir(&cache.path).unwrap();
                            }
                            fails
                        });
                        model.blocks.clear();
                        prop_assert_eq!(cache.retire().is_err(), fails);
                    }
                }
                let used: u64 = models.iter().map(|m| m.blocks.len() as u64 * charge).sum();
                prop_assert_eq!(lock(&budget).used, used);
                prop_assert!(used <= limit);
            }

            for (cache, model) in caches.iter().zip(&models) {
                if model.retired.is_none() {
                    let on_disk: u64 = fs::read_dir(&cache.path)
                        .unwrap()
                        .map(|entry| {
                            File::open(entry.unwrap().path())
                                .unwrap()
                                .allocated_size()
                                .unwrap()
                        })
                        .sum();
                    prop_assert_eq!(on_disk, model.blocks.len() as u64 * charge);
                }
                for (&(file, block), expected) in &model.blocks {
                    let mut bytes = vec![0; BLOCK as usize];
                    cache.read(file, block * BLOCK, &mut bytes).unwrap();
                    prop_assert!(&bytes == expected, "wrong bytes in {file}-{block}");
                }
            }
        }
    }
}
