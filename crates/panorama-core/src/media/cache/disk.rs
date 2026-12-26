//! Owner directories and disk accounting.

use crate::media::{MediaError, token};
use fs4::fs_std::FileExt;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const LOCK: &str = "owner.lock";
/// Far longer than an owner takes from making its folder to locking it.
const SETTING_UP: Duration = Duration::from_secs(60 * 60);

pub(super) struct Disk {
    pub path: PathBuf,
    pub lock: Option<File>,
}

fn directory(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

fn owner_name(name: &str) -> bool {
    let mut parts = name.split('-');
    parts.next() == Some("owner")
        && parts
            .next()
            .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
        && parts.next().is_some_and(|random| {
            !random.is_empty()
                && random
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        && parts.next().is_some()
}

/// Whether nothing has been added to a folder without a lock for long enough that no owner is
/// still setting it up.
fn abandoned(entry: &fs::DirEntry) -> bool {
    entry
        .metadata()
        .and_then(|metadata| metadata.modified())
        .is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= SETTING_UP))
}

/// Deletes an owner's folder, its `lock` last: whatever is left when that is cut short still
/// reads as an ended owner's, and the next start deletes the rest.
fn remove(path: &Path, lock: Option<File>) {
    for entry in fs::read_dir(path).into_iter().flatten().flatten() {
        if entry.file_name() == LOCK {
            continue;
        }
        let removed = if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            fs::remove_dir_all(entry.path())
        } else {
            fs::remove_file(entry.path())
        };
        if removed.is_err() {
            return;
        }
    }
    drop(lock);
    let _ = fs::remove_dir_all(path);
}

impl Disk {
    pub fn open(root: &Path) -> Result<Self, MediaError> {
        directory(root).map_err(|_| MediaError::Transport)?;
        for entry in fs::read_dir(root)
            .map_err(|_| MediaError::Transport)?
            .flatten()
        {
            if !entry.file_type().is_ok_and(|kind| kind.is_dir())
                || !owner_name(&entry.file_name().to_string_lossy())
            {
                continue;
            }
            match options().open(entry.path().join(LOCK)) {
                Ok(file) if file.try_lock().is_ok() => remove(&entry.path(), Some(file)),
                // Its owner ended while deleting it. A new owner's folder may also be without a
                // lock, but only for a moment.
                Err(error) if error.kind() == io::ErrorKind::NotFound && abandoned(&entry) => {
                    remove(&entry.path(), None);
                }
                _ => {}
            }
        }
        let path = root.join(format!(
            "owner-{}-{}-{}",
            std::process::id(),
            &token()?[..16],
            token()?
        ));
        #[cfg(unix)]
        let staging = root.join(format!("pending-{}", token()?));
        #[cfg(not(unix))]
        let staging = path.clone();
        directory(&staging).map_err(|_| MediaError::Transport)?;
        let result = (|| {
            let file = options()
                .create_new(true)
                .open(staging.join(LOCK))
                .map_err(|_| MediaError::Transport)?;
            file.try_lock().map_err(|_| MediaError::Transport)?;
            #[cfg(unix)]
            fs::rename(&staging, &path).map_err(|_| MediaError::Transport)?;
            Ok(Self {
                path: path.clone(),
                lock: Some(file),
            })
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(staging);
        }
        result
    }

    pub fn allocation(&self, bytes: u64, reserve: u64) -> Option<u64> {
        let stats = fs4::statvfs(&self.path).ok()?;
        let block = stats.allocation_granularity().max(1);
        let allocated = bytes
            .div_ceil(block)
            .checked_mul(block)?
            .checked_add(block)?;
        (stats.available_space().checked_sub(allocated)? >= reserve).then_some(allocated)
    }

    pub fn write(&self, key: &str, bytes: &[u8], allocated: u64) -> io::Result<(PathBuf, u64)> {
        let path = self
            .path
            .join(format!("{:x}", Sha256::digest(key.as_bytes())));
        let result = (|| {
            let mut file = options().create_new(true).open(&path)?;
            file.write_all(bytes)?;
            let actual = (file.allocated_size()?.saturating_add(4096)).max(allocated);
            Ok((path.clone(), actual))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&path);
        }
        result
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        remove(&self.path, self.lock.take());
    }
}
