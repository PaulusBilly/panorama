use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

use sha2::{Digest, Sha256};

use super::{ImageError, ImageLoaderOptions, ImageUrl};

static TEMP_ID: AtomicU64 = AtomicU64::new(0);

pub(super) struct Cache {
    root: PathBuf,
    lock_path: PathBuf,
    budget: u64,
    body_cap: u64,
    index: Mutex<Index>,
    local_generation: AtomicU64,
    #[cfg(test)]
    blocked_lock: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

/// What is on disk, as of the lock file's `revision`.
#[derive(Default)]
struct Index {
    entries: HashMap<PathBuf, Entry>,
    /// `None` until the first scan.
    revision: Option<u64>,
}

struct Entry {
    bytes: u64,
    modified: SystemTime,
}

/// The lock file's contents: two little-endian integers. A file that ends early reads as zeros.
#[derive(Clone, Copy)]
struct Shared {
    /// Counts clears, so a download that began before one is not kept.
    generation: u64,
    /// Counts files added and removed, so an index that saw the latest needs no scan.
    revision: u64,
}

impl Shared {
    fn read(lock: &mut File) -> Result<Self, ImageError> {
        lock.seek(SeekFrom::Start(0))
            .map_err(|_| ImageError::Cache)?;
        let mut bytes = Vec::with_capacity(16);
        lock.take(16)
            .read_to_end(&mut bytes)
            .map_err(|_| ImageError::Cache)?;
        bytes.resize(16, 0);
        let (generation, revision) = bytes.split_at(8);
        let number = |bytes: &[u8]| bytes.try_into().map(u64::from_le_bytes);
        Ok(Self {
            generation: number(generation).map_err(|_| ImageError::Cache)?,
            revision: number(revision).map_err(|_| ImageError::Cache)?,
        })
    }

    fn write(self, lock: &mut File) -> Result<(), ImageError> {
        lock.seek(SeekFrom::Start(0))
            .map_err(|_| ImageError::Cache)?;
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&self.generation.to_le_bytes());
        bytes[8..].copy_from_slice(&self.revision.to_le_bytes());
        lock.write_all(&bytes).map_err(|_| ImageError::Cache)
    }
}

impl Cache {
    pub(super) fn new(options: &ImageLoaderOptions) -> Result<Self, ImageError> {
        fs::create_dir_all(&options.cache_dir).map_err(|_| ImageError::Cache)?;
        let root = fs::canonicalize(&options.cache_dir).map_err(|_| ImageError::Cache)?;
        if root.parent().is_none() {
            return Err(ImageError::Cache);
        }
        let mut lock_name = root.as_os_str().to_owned();
        lock_name.push(".images.lock");
        let cache = Self {
            root,
            lock_path: PathBuf::from(lock_name),
            budget: options.max_disk_bytes,
            body_cap: options.max_body_bytes,
            index: Mutex::default(),
            local_generation: AtomicU64::new(0),
            #[cfg(test)]
            blocked_lock: Mutex::new(None),
        };
        // Without this file nothing else works, so that is told here.
        cache.lock_file()?;
        Ok(cache)
    }

    /// Counts what is on disk, removes what an interrupted download left and what is over the
    /// budget. The directory walk runs unlocked so initial artwork reads do not wait behind it;
    /// `.tmp-*` cleanup and pruning still run under the cache lock.
    pub(super) fn tidy(&self) -> Result<(), ImageError> {
        let before = self.with_lock(|index, lock| {
            let revision = Shared::read(lock)?.revision;
            Ok((index.revision != Some(revision)).then_some(revision))
        })?;
        let Some(before) = before else {
            return self.with_lock(|index, lock| self.prune(index, lock));
        };
        let (entries, stale_temps) = scan_unlocked(&self.root)?;
        self.with_lock(|index, lock| {
            let current = Shared::read(lock)?.revision;
            if current == before {
                for temp in stale_temps {
                    match fs::remove_file(temp) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(_) => return Err(ImageError::Cache),
                    }
                }
                index.entries = entries;
                index.revision = Some(current);
            } else {
                self.catch_up(index, lock)?;
            }
            self.prune(index, lock)
        })
    }

    pub(super) fn key(url: &ImageUrl) -> String {
        format!("{:x}", Sha256::digest(url.0.as_str().as_bytes()))
    }

    fn path(&self, key: &str) -> PathBuf {
        self.root.join(&key[..2]).join(key)
    }

    /// The original's bytes, read whole before the lock is released. Decoding them is left to
    /// the caller, so one picture never waits for another's; see [`Self::discard`].
    pub(super) fn read(&self, key: &str) -> Result<(Option<Vec<u8>>, u64), ImageError> {
        self.with_lock(|index, lock| {
            let generation = Shared::read(lock)?.generation;
            let path = self.path(key);
            let mut file = match OpenOptions::new().read(true).write(true).open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok((None, generation));
                }
                Err(_) => return Err(ImageError::Cache),
            };
            let mut bytes = Vec::new();
            (&mut file)
                .take(self.body_cap.saturating_add(1))
                .read_to_end(&mut bytes)
                .map_err(|_| ImageError::Cache)?;
            if bytes.len() as u64 > self.body_cap {
                drop(file);
                self.remove(&path, index, lock)?;
                return Ok((None, generation));
            }
            let modified = touch(&file, index)?;
            index.entries.insert(
                path,
                Entry {
                    bytes: bytes.len() as u64,
                    modified,
                },
            );
            Ok((Some(bytes), generation))
        })
    }

    /// Removes an original that turned out not to decode, unless it was replaced meanwhile.
    pub(super) fn discard(&self, key: &str, bytes: &[u8]) -> Result<(), ImageError> {
        self.with_lock(|index, lock| {
            let path = self.path(key);
            let mut file = match File::open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(_) => return Err(ImageError::Cache),
            };
            if file.metadata().map_err(|_| ImageError::Cache)?.len() != bytes.len() as u64 {
                return Ok(());
            }
            let mut buf = [0; 8192];
            for part in bytes.chunks(buf.len()) {
                let chunk = &mut buf[..part.len()];
                file.read_exact(chunk).map_err(|_| ImageError::Cache)?;
                if chunk != part {
                    return Ok(());
                }
            }
            drop(file);
            self.remove(&path, index, lock)
        })
    }

    /// Whether an original is on disk. It may still turn out not to decode.
    pub(super) fn contains(&self, key: &str) -> Result<bool, ImageError> {
        self.with_lock(|_, _| Ok(self.path(key).is_file()))
    }

    pub(super) fn local_generation(&self) -> u64 {
        self.local_generation.load(Ordering::SeqCst)
    }

    pub(super) fn invalidate(&self) {
        self.local_generation.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(super) fn on_blocked_lock(&self, hook: Box<dyn FnOnce() + Send>) {
        *self.blocked_lock.lock().unwrap() = Some(hook);
    }

    pub(super) fn insert(
        &self,
        key: &str,
        bytes: &[u8],
        epoch: u64,
        local_epoch: u64,
    ) -> Result<(), ImageError> {
        self.with_lock(|index, lock| {
            if self.local_generation() != local_epoch
                || Shared::read(lock)?.generation != epoch
                || bytes.len() as u64 > self.budget
            {
                return Ok(());
            }
            self.catch_up(index, lock)?;
            let path = self.path(key);
            // Another loader can touch files without changing the revision. Refresh
            // their timestamps before assigning the newest one if we need to evict.
            let previous = index.entries.get(&path).map_or(0, |entry| entry.bytes);
            let growth = (bytes.len() as u64).saturating_sub(previous);
            if self.over_budget(index, growth).is_some() {
                self.rescan(index, lock)?;
            }
            let parent = path.parent().ok_or(ImageError::Cache)?;
            fs::create_dir_all(parent).map_err(|_| ImageError::Cache)?;
            let (temporary, mut file) = temporary(parent)?;
            file.write_all(bytes).map_err(|_| ImageError::Cache)?;
            // Not flushed to the drive, which would hold up every other picture. One that a power
            // cut damages fails to decode and is downloaded again.
            let modified = touch(&file, index)?;
            drop(file);
            self.changed(index, lock)?;
            fs::rename(&temporary.0, &path).map_err(|_| ImageError::Cache)?;
            index.entries.insert(
                path,
                Entry {
                    bytes: bytes.len() as u64,
                    modified,
                },
            );
            self.prune(index, lock)
        })
    }

    pub(super) fn clear(&self) -> Result<(), ImageError> {
        self.with_lock(|index, lock| {
            let shared = Shared::read(lock)?;
            let cleared = Shared {
                generation: shared.generation.wrapping_add(1),
                revision: shared.revision.wrapping_add(1),
            };
            cleared.write(lock)?;
            lock.sync_all().map_err(|_| ImageError::Cache)?;
            for entry in fs::read_dir(&self.root).map_err(|_| ImageError::Cache)? {
                let entry = entry.map_err(|_| ImageError::Cache)?;
                if entry.file_type().map_err(|_| ImageError::Cache)?.is_dir() {
                    fs::remove_dir_all(entry.path()).map_err(|_| ImageError::Cache)?;
                } else {
                    fs::remove_file(entry.path()).map_err(|_| ImageError::Cache)?;
                }
            }
            index.entries.clear();
            index.revision = Some(cleared.revision);
            Ok(())
        })
    }

    /// Rebuilds the index from disk.
    fn rescan(&self, index: &mut Index, lock: &mut File) -> Result<(), ImageError> {
        index.entries = scan(&self.root)?;
        index.revision = Some(Shared::read(lock)?.revision);
        Ok(())
    }

    /// Rebuilds the index if another loader or process added or removed files since: what they
    /// added counts toward the budget.
    fn catch_up(&self, index: &mut Index, lock: &mut File) -> Result<(), ImageError> {
        if index.revision == Some(Shared::read(lock)?.revision) {
            return Ok(());
        }
        self.rescan(index, lock)
    }

    /// Tells other indexes that the files are about to change. This one stays current only if it
    /// was: its caller makes the same change to it.
    fn changed(&self, index: &mut Index, lock: &mut File) -> Result<(), ImageError> {
        let mut shared = Shared::read(lock)?;
        let current = index.revision == Some(shared.revision);
        shared.revision = shared.revision.wrapping_add(1);
        shared.write(lock)?;
        index.revision = current.then_some(shared.revision);
        Ok(())
    }

    fn remove(&self, path: &Path, index: &mut Index, lock: &mut File) -> Result<(), ImageError> {
        self.changed(index, lock)?;
        fs::remove_file(path).map_err(|_| ImageError::Cache)?;
        index.entries.remove(path);
        Ok(())
    }

    fn lock_file(&self) -> Result<File, ImageError> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&self.lock_path)
            .map_err(|_| ImageError::Cache)
    }

    /// Runs `action` holding the lock. The index may miss what other processes just changed.
    fn with_lock<T>(
        &self,
        action: impl FnOnce(&mut Index, &mut File) -> Result<T, ImageError>,
    ) -> Result<T, ImageError> {
        let mut index = self.index.lock().unwrap_or_else(|e| e.into_inner());
        let mut lock = self.lock_file()?;
        #[cfg(test)]
        if let Some(hook) = self.blocked_lock.lock().unwrap().take() {
            match lock.try_lock() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => {
                    hook();
                    lock.lock().map_err(|_| ImageError::Cache)?;
                }
                Err(_) => return Err(ImageError::Cache),
            }
        } else {
            lock.lock().map_err(|_| ImageError::Cache)?;
        }
        #[cfg(not(test))]
        lock.lock().map_err(|_| ImageError::Cache)?;
        action(&mut index, &mut lock)
    }

    fn over_budget(&self, index: &Index, growth: u64) -> Option<u64> {
        let total = index
            .entries
            .values()
            .fold(growth, |total, entry| total.saturating_add(entry.bytes));
        (total > self.budget).then_some(total)
    }

    fn prune(&self, index: &mut Index, lock: &mut File) -> Result<(), ImageError> {
        let Some(mut total) = self.over_budget(index, 0) else {
            return Ok(());
        };
        let watermark = (self.budget as u128 * 9 / 10) as u64;
        let mut oldest: Vec<_> = index
            .entries
            .iter()
            .map(|(path, entry)| (entry.modified, path.clone(), entry.bytes))
            .collect();
        oldest.sort();
        self.changed(index, lock)?;
        for (_, path, bytes) in oldest {
            if total <= watermark {
                break;
            }
            fs::remove_file(&path).map_err(|_| ImageError::Cache)?;
            index.entries.remove(&path);
            total = total.saturating_sub(bytes);
        }
        Ok(())
    }
}

fn scan(root: &Path) -> Result<HashMap<PathBuf, Entry>, ImageError> {
    let (entries, stale_temps) = scan_unlocked(root)?;
    for temp in stale_temps {
        match fs::remove_file(temp) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(ImageError::Cache),
        }
    }
    Ok(entries)
}

fn scan_unlocked(root: &Path) -> Result<(HashMap<PathBuf, Entry>, Vec<PathBuf>), ImageError> {
    let mut index = HashMap::new();
    let mut stale_temps = Vec::new();
    for directory in fs::read_dir(root).map_err(|_| ImageError::Cache)? {
        let directory = directory.map_err(|_| ImageError::Cache)?;
        let prefix = directory.file_name().to_string_lossy().into_owned();
        if !directory
            .file_type()
            .map_err(|_| ImageError::Cache)?
            .is_dir()
            || !hex_name(&prefix, 2)
        {
            continue;
        }
        for file in fs::read_dir(directory.path()).map_err(|_| ImageError::Cache)? {
            let file = file.map_err(|_| ImageError::Cache)?;
            if !file.file_type().map_err(|_| ImageError::Cache)?.is_file() {
                continue;
            }
            let name = file.file_name().to_string_lossy().into_owned();
            if name.starts_with(".tmp-") {
                stale_temps.push(file.path());
            } else if hex_name(&name, 64) && name.starts_with(&prefix) {
                match file.metadata() {
                    Ok(metadata) => {
                        index.insert(
                            file.path(),
                            Entry {
                                bytes: metadata.len(),
                                modified: metadata.modified().map_err(|_| ImageError::Cache)?,
                            },
                        );
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(_) => return Err(ImageError::Cache),
                }
            }
        }
    }
    Ok((index, stale_temps))
}

fn hex_name(name: &str, length: usize) -> bool {
    name.len() == length
        && name
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn touch(file: &File, index: &Index) -> Result<SystemTime, ImageError> {
    let latest = index.entries.values().map(|entry| entry.modified).max();
    let now = SystemTime::now();
    let time = latest
        .and_then(|time| time.checked_add(Duration::from_millis(1)))
        .map_or(now, |time| time.max(now));
    file.set_modified(time).map_err(|_| ImageError::Cache)?;
    Ok(time)
}

struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn temporary(parent: &Path) -> Result<(Temporary, File), ImageError> {
    loop {
        let id = TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".tmp-{}-{id}", std::process::id()));
        match File::create_new(&path) {
            Ok(file) => return Ok((Temporary(path), file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(ImageError::Cache),
        }
    }
}
