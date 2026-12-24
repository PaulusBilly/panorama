//! Bounded memory/disk chunk cache.

mod disk;
use super::{MediaError, lock};
use bytes::Bytes;
use disk::Disk;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};

/// Cache admission and disk reserve limits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaCacheOptions {
    /// Parent containing this process's private owner directory.
    pub directory: PathBuf,
    /// Budget shared by resident data and in-flight reservations.
    pub max_memory_bytes: u64,
    /// Budget for allocated chunk files plus directory overhead. Zero keeps everything in memory
    /// and never touches the disk.
    pub max_disk_bytes: u64,
    /// Disk space left available to other applications.
    pub reserve_free_bytes: u64,
}

/// Current resident, allocated and reserved byte counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Resident completed chunks.
    pub memory_bytes: u64,
    /// Allocated disk files and directory overhead.
    pub disk_bytes: u64,
    /// Buffers reserved before allocation.
    pub reserved_bytes: u64,
}

struct Entry {
    data: Option<Bytes>,
    file: Option<PathBuf>,
    bytes: u64,
    allocated: u64,
}
struct State {
    options: MediaCacheOptions,
    disk: Option<Arc<Disk>>,
    entries: HashMap<String, Entry>,
    order: VecDeque<String>,
    pins: HashMap<String, usize>,
    retired: HashSet<String>,
    reservations: HashMap<String, (u64, u64)>,
    next_lease: u64,
    stats: CacheStats,
    /// The last chunk went to disk: false without a disk, or while it is too full.
    on_disk: bool,
    closed: bool,
}

impl State {
    fn trim(&mut self, needed: u64) -> bool {
        let keys: Vec<_> = self.order.iter().cloned().collect();
        for key in keys {
            if self.fits(needed) {
                break;
            }
            if self.pins.contains_key(&key) {
                continue;
            }
            if let Some(entry) = self.entries.get_mut(&key)
                && entry.data.take().is_some()
            {
                self.stats.memory_bytes -= entry.bytes;
                if entry.file.is_none() {
                    self.entries.remove(&key);
                    self.order.retain(|old| old != &key);
                }
            }
        }
        self.fits(needed)
    }
    fn fits(&self, needed: u64) -> bool {
        self.stats
            .memory_bytes
            .saturating_add(self.stats.reserved_bytes)
            .saturating_add(needed)
            <= self.options.max_memory_bytes
    }
    /// Forgets an entry and returns its file, for the caller to delete once unlocked.
    #[must_use]
    fn remove(&mut self, key: &str) -> Option<PathBuf> {
        let entry = self.entries.remove(key)?;
        self.stats.disk_bytes -= entry.allocated;
        if entry.data.is_some() {
            self.stats.memory_bytes -= entry.bytes;
        }
        self.order.retain(|old| old != key);
        entry.file
    }
    fn release(&mut self, key: &str, lease: u64) {
        if self
            .reservations
            .get(key)
            .is_some_and(|(_, owner)| *owner == lease)
            && let Some((bytes, _)) = self.reservations.remove(key)
        {
            self.stats.reserved_bytes -= bytes;
        }
    }
    fn reserve(&mut self, key: &str, bytes: u64) -> Result<Option<u64>, MediaError> {
        if bytes > self.options.max_memory_bytes || bytes > super::range::MAX_SAFE_INTEGER {
            return Err(MediaError::ChunkTooLarge);
        }
        if self.closed {
            return Err(MediaError::Closed);
        }
        if self.reservations.contains_key(key) || !self.trim(bytes) {
            return Ok(None);
        }
        self.next_lease = self
            .next_lease
            .checked_add(1)
            .ok_or(MediaError::Admission)?;
        self.reservations
            .insert(key.to_owned(), (bytes, self.next_lease));
        self.stats.reserved_bytes += bytes;
        Ok(Some(self.next_lease))
    }
    fn is_retired(&self, key: &str) -> bool {
        self.retired.iter().any(|prefix| key.starts_with(prefix))
    }
    /// Checks that `key` may be written and marks the write as under way. `false` means the
    /// entry is already here. The mark holds no memory: the bytes still belong to the download
    /// that made them, and counting them twice would hold back other downloads meanwhile.
    fn begin_write(&mut self, key: &str, length: u64) -> Result<bool, MediaError> {
        if self.closed || !self.trim(length) {
            return Err(MediaError::Admission);
        }
        if self.entries.contains_key(key) {
            return Ok(false);
        }
        if self.is_retired(key) {
            return Err(MediaError::Closed);
        }
        self.reservations.insert(format!("write:{key}"), (0, 0));
        Ok(true)
    }
    /// Evicts until `allocated` more bytes fit on disk. Returns whether they do, and the
    /// evicted files.
    fn make_room(&mut self, allocated: u64) -> (bool, Vec<PathBuf>) {
        let mut files = vec![];
        let keys: Vec<_> = self.order.iter().cloned().collect();
        for key in keys {
            if self.disk_fits(allocated) {
                break;
            }
            if !self.pins.contains_key(&key) {
                files.extend(self.remove(&key));
            }
        }
        (self.disk_fits(allocated), files)
    }
    fn disk_fits(&self, allocated: u64) -> bool {
        self.stats.disk_bytes.saturating_add(allocated) <= self.options.max_disk_bytes
    }
    /// Admits written bytes. A file it doesn't take stays in `file`, for the caller to delete.
    fn finish_write(
        &mut self,
        key: &str,
        bytes: Bytes,
        file: &mut Option<(PathBuf, u64)>,
    ) -> Result<(), MediaError> {
        self.reservations.remove(&format!("write:{key}"));
        let retired = self.is_retired(key);
        self.forget_retired();
        if self.closed || retired {
            return Err(MediaError::Closed);
        }
        let length = bytes.len() as u64;
        // The bytes are kept in memory only while there's room for them twice, as in TS.
        let data = self.trim(length.saturating_mul(2)).then_some(bytes);
        let stored = file.take_if(|(_, allocated)| self.disk_fits(*allocated));
        self.on_disk = stored.is_some();
        if data.is_none() && stored.is_none() {
            return Err(MediaError::Admission);
        }
        if data.is_some() {
            self.stats.memory_bytes += length;
        }
        let (file, allocated) = stored.unzip();
        let allocated = allocated.unwrap_or(0);
        self.stats.disk_bytes += allocated;
        self.entries.insert(
            key.to_owned(),
            Entry {
                data,
                file,
                bytes: length,
                allocated,
            },
        );
        self.order.push_back(key.to_owned());
        Ok(())
    }
    /// Forgets retired sessions with no reader or write still under way; anything else of
    /// theirs is already gone, so only a late write could need refusing.
    fn forget_retired(&mut self) {
        let (pins, reservations) = (&self.pins, &self.reservations);
        self.retired.retain(|prefix| {
            pins.keys().any(|key| key.starts_with(prefix.as_str()))
                || reservations.keys().any(|key| {
                    key.strip_prefix("write:")
                        .unwrap_or(key)
                        .starts_with(prefix.as_str())
                })
        });
    }
    /// Returns the owner directory, which goes once nothing is using it any more.
    #[must_use]
    fn close(&mut self) -> Option<Arc<Disk>> {
        self.closed = true;
        self.entries.clear();
        self.order.clear();
        self.pins.clear();
        self.retired.clear();
        self.reservations.clear();
        self.stats = CacheStats::default();
        self.disk.take()
    }
}

/// Serialized cache; disk operations run on Tokio's blocking pool.
///
/// `state` is never held while the disk is used: playback checks it from async tasks, often
/// under its own locks, so a slow disk would hold up the whole session.
#[derive(Clone)]
pub struct MediaCache {
    state: Arc<Mutex<State>>,
    /// Runs reads and writes of chunk files one at a time. Taken before `state`.
    io: Arc<Mutex<()>>,
}

impl MediaCache {
    /// Creates a private owner directory, falling back to memory if unavailable.
    pub async fn open(options: MediaCacheOptions) -> Result<Self, MediaError> {
        if options.max_memory_bytes < super::proxy::CHUNK_BYTES {
            return Err(MediaError::MemoryBudget);
        }
        tokio::task::spawn_blocking(move || {
            let disk = (options.max_disk_bytes > 0)
                .then(|| Disk::open(&options.directory).ok().map(Arc::new))
                .flatten();
            let on_disk = disk.is_some();
            let disk_bytes = if on_disk { 4096 } else { 0 };
            Self {
                state: Arc::new(Mutex::new(State {
                    options,
                    disk,
                    entries: Default::default(),
                    order: Default::default(),
                    pins: Default::default(),
                    retired: Default::default(),
                    reservations: Default::default(),
                    next_lease: 0,
                    stats: CacheStats {
                        disk_bytes,
                        ..Default::default()
                    },
                    on_disk,
                    closed: false,
                })),
                io: Default::default(),
            }
        })
        .await
        .map_err(|_| MediaError::Transport)
    }
    /// Tests membership without reading disk.
    pub fn has(&self, key: &str) -> bool {
        let state = lock(&self.state);
        !state.closed && state.entries.contains_key(key)
    }
    /// Whether chunks are reaching the disk rather than only memory.
    pub fn on_disk(&self) -> bool {
        lock(&self.state).on_disk
    }
    /// Most bytes worth fetching ahead of a reader: a third of what holds them. What was just
    /// played counts as newer than what was fetched before it, so with less room to spare the
    /// chunks about to play would be evicted first, and fetched again in a loop.
    pub fn ahead_budget(&self) -> u64 {
        let state = lock(&self.state);
        if state.on_disk {
            state.options.max_disk_bytes / 3
        } else {
            state.options.max_memory_bytes / 3
        }
    }
    /// Reads and touches a completed entry. Disk reads require available memory.
    pub async fn get(&self, key: &str) -> Option<Bytes> {
        {
            let mut state = lock(&self.state);
            let entry = state.entries.get(key)?;
            if let Some(data) = entry.data.clone() {
                state.order.retain(|old| old != key);
                state.order.push_back(key.to_owned());
                return Some(data);
            }
            entry.file.as_ref()?;
        }
        let cache = self.clone();
        let key = key.to_owned();
        tokio::task::spawn_blocking(move || cache.read(&key))
            .await
            .ok()
            .flatten()
    }
    fn read(&self, key: &str) -> Option<Bytes> {
        let _io = lock(&self.io);
        let (file, length) = {
            let mut state = lock(&self.state);
            let entry = state.entries.get(key)?;
            let (data, file, length) = (entry.data.clone(), entry.file.clone(), entry.bytes);
            state.order.retain(|old| old != key);
            state.order.push_back(key.to_owned());
            if data.is_some() {
                return data;
            }
            if !state.reservations.contains_key(key) && !state.trim(length) {
                return None;
            }
            (file?, length)
        };
        match fs::read(file) {
            Ok(bytes) if bytes.len() as u64 == length => Some(Bytes::from(bytes)),
            _ => {
                let file = lock(&self.state).remove(key);
                delete(file);
                None
            }
        }
    }
    /// Admits a completed chunk, respecting pins, write reservations and disk budget.
    pub async fn put(&self, key: &str, bytes: Bytes) -> Result<(), MediaError> {
        let cache = self.clone();
        let key = key.to_owned();
        tokio::task::spawn_blocking(move || cache.write(&key, bytes))
            .await
            .map_err(|_| MediaError::Transport)?
    }
    fn write(&self, key: &str, bytes: Bytes) -> Result<(), MediaError> {
        let _io = lock(&self.io);
        let (disk, reserve) = {
            let mut state = lock(&self.state);
            if !state.begin_write(key, bytes.len() as u64)? {
                return Ok(());
            }
            (state.disk.clone(), state.options.reserve_free_bytes)
        };
        let mut file = disk.and_then(|disk| {
            let allocated = disk.allocation(bytes.len() as u64, reserve)?;
            let (fits, evicted) = lock(&self.state).make_room(allocated);
            delete(evicted);
            if !fits {
                return None;
            }
            disk.write(key, &bytes, allocated).ok()
        });
        let result = lock(&self.state).finish_write(key, bytes, &mut file);
        delete(file.map(|(file, _)| file));
        result
    }
    /// Adds one reader reference, including before an entry exists.
    pub fn pin(&self, key: &str) {
        *lock(&self.state).pins.entry(key.to_owned()).or_default() += 1;
    }
    /// Releases one reference and removes a retired entry after its last reader.
    pub fn unpin(&self, key: &str) {
        let mut state = lock(&self.state);
        if let Some(count) = state.pins.get_mut(key)
            && *count > 1
        {
            *count -= 1;
            return;
        }
        state.pins.remove(key);
        if state.is_retired(key) {
            let file = state.remove(key);
            state.forget_retired();
            drop(state);
            delete(file);
        }
    }
    /// Reserves memory for one owner; None indicates temporary cache pressure.
    pub fn reserve(&self, key: &str, bytes: u64) -> Result<Option<u64>, MediaError> {
        lock(&self.state).reserve(key, bytes)
    }
    /// Releases an in-flight allocation reservation only when its lease matches.
    pub fn release(&self, key: &str, lease: u64) {
        lock(&self.state).release(key, lease);
    }
    /// Retires all entries with a session prefix, preserving active reader pins.
    pub async fn remove_session(&self, prefix: &str) {
        let state = self.state.clone();
        let prefix = prefix.to_owned();
        let _ = tokio::task::spawn_blocking(move || {
            let mut state = lock(&state);
            state.retired.insert(prefix.clone());
            let keys: Vec<_> = state
                .entries
                .keys()
                .filter(|key| key.starts_with(&prefix) && !state.pins.contains_key(*key))
                .cloned()
                .collect();
            let files: Vec<_> = keys.iter().filter_map(|key| state.remove(key)).collect();
            state.forget_retired();
            drop(state);
            delete(files);
        })
        .await;
    }
    /// Returns current budget accounting.
    pub fn stats(&self) -> CacheStats {
        lock(&self.state).stats
    }
    /// Removes only this cache's owner directory after queued operations finish.
    pub async fn close(&self) {
        let cache = self.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _io = lock(&cache.io);
            cache.close_now();
        })
        .await;
    }
    pub(crate) fn close_now(&self) {
        let disk = lock(&self.state).close();
        drop(disk);
    }
}

impl Drop for State {
    fn drop(&mut self) {
        drop(self.close());
    }
}

fn delete(files: impl IntoIterator<Item = PathBuf>) {
    for file in files {
        let _ = fs::remove_file(file);
    }
}

#[cfg(test)]
mod tests;
