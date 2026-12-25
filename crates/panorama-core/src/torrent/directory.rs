use super::{DiskError, TorrentError, lock};
use cap_std::fs::{Dir, Metadata};
use same_file::Handle;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Mutex,
};

pub(super) struct OwnedDir {
    pub path: PathBuf,
    inner: Mutex<Option<Directory>>,
    root: Mutex<Option<Directory>>,
}

struct Directory {
    parent: Dir,
    name: OsString,
    dir: Dir,
    identity: Handle,
    /// The locked claim file of a live session's directory.
    claim: Option<std::fs::File>,
}

/// When to delete what dead launches left, which takes seconds for gigabytes of blocks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Sweep {
    /// Before the session begins, which may need the space.
    First,
    /// Beside the session, on a thread of its own. The next launch sweeps what it did not finish.
    Beside,
}

/// A live session holds this file locked, so a sweep never clears its directory.
const CLAIM: &str = ".claim";

impl OwnedDir {
    #[cfg(test)]
    pub fn create(path: &Path) -> Result<Self, TorrentError> {
        let path = std::path::absolute(path)?;
        let parent = Dir::open_ambient_dir(
            path.parent().ok_or(TorrentError::InvalidSource)?,
            cap_std::ambient_authority(),
        )?;
        Self::create_in(parent, path)
    }

    /// Treats `path` as a persistent root: creates or opens it without following
    /// links, sweeps stale token-named children left by dead launches, and
    /// creates a fresh exclusive per-launch child that this value owns.
    pub fn create_session(path: &Path, sweep: Sweep) -> Result<Self, TorrentError> {
        let path = std::path::absolute(path)?;
        let name = path
            .file_name()
            .ok_or(TorrentError::InvalidSource)?
            .to_owned();
        let parent = Dir::open_ambient_dir(
            path.parent().ok_or(TorrentError::InvalidSource)?,
            cap_std::ambient_authority(),
        )?;
        match parent.create_dir(&name) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let root = Directory::open(parent, name)?;
        root.verify()?;
        let beside = sweep == Sweep::Beside
            && Directory::open(root.parent.try_clone()?, root.name.clone())
                .and_then(|root| {
                    std::thread::Builder::new()
                        .name("panorama-torrent-sweep".into())
                        .spawn(move || root.sweep())
                })
                .is_ok();
        if !beside {
            root.sweep();
        }
        let mut attempts = 0;
        loop {
            let token = session_token()?;
            match root.dir.create_dir(&token) {
                Ok(()) => {
                    if let Some(directory) =
                        Directory::claim_new(root.dir.try_clone()?, OsString::from(&token))?
                    {
                        return Ok(Self {
                            path: path.join(&token),
                            inner: Mutex::new(Some(directory)),
                            root: Mutex::new(Some(root)),
                        });
                    }
                    attempts += 1;
                    if attempts > 8 {
                        return Err(TorrentError::Engine);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && attempts < 8 => {
                    attempts += 1;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub fn child(&self, name: &str) -> Result<Self, TorrentError> {
        let inner = lock(&self.inner);
        let directory = inner.as_ref().ok_or(TorrentError::Cancelled)?;
        directory.verify()?;
        Self::create_in(directory.dir.try_clone()?, self.path.join(name))
    }

    fn create_in(parent: Dir, path: PathBuf) -> Result<Self, TorrentError> {
        let name = path
            .file_name()
            .ok_or(TorrentError::InvalidSource)?
            .to_owned();
        parent.create_dir(&name)?;
        Self::open_created(parent, path)
    }

    fn open_created(parent: Dir, path: PathBuf) -> Result<Self, TorrentError> {
        let name = path
            .file_name()
            .ok_or(TorrentError::InvalidSource)?
            .to_owned();
        let directory = Directory::open(parent, name)?;
        directory.verify()?;
        Ok(Self {
            path,
            inner: Mutex::new(Some(directory)),
            root: Mutex::new(None),
        })
    }

    pub fn with<T>(
        &self,
        operation: impl FnOnce(&Dir) -> std::io::Result<T>,
    ) -> std::io::Result<T> {
        let inner = lock(&self.inner);
        let directory = inner
            .as_ref()
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
        operation(&directory.dir)
    }

    pub fn remove(&self) -> Result<(), TorrentError> {
        self.remove_owned()?;
        if let Some(root) = lock(&self.root).take() {
            // Best effort: another launch may still own a child of the root.
            let (parent, name) = root.close();
            let _ = parent.remove_dir(name);
        }
        Ok(())
    }

    fn remove_owned(&self) -> Result<(), TorrentError> {
        let mut inner = lock(&self.inner);
        let Some(directory) = inner.as_ref() else {
            return Ok(());
        };
        directory.verify()?;
        directory.clear()?;
        inner.take().ok_or(TorrentError::Engine)?.remove()?;
        Ok(())
    }
}

impl Directory {
    fn open(parent: Dir, name: OsString) -> std::io::Result<Self> {
        reject_link(&parent.symlink_metadata(&name)?)?;
        let parent_file = parent.try_clone()?.into_std_file();
        let file = cap_primitives::fs::open_dir_nofollow(&parent_file, Path::new(&name))?;
        let identity = Handle::from_file(file.try_clone()?)?;
        let dir = Dir::from_std_file(file);
        reject_link(&dir.dir_metadata()?)?;
        Ok(Self {
            parent,
            name,
            dir,
            identity,
            claim: None,
        })
    }

    fn verify(&self) -> std::io::Result<()> {
        reject_link(&self.parent.symlink_metadata(&self.name)?)?;
        let parent = self.parent.try_clone()?.into_std_file();
        let file = cap_primitives::fs::open_dir_nofollow(&parent, Path::new(&self.name))?;
        if self.identity != Handle::from_file(file)? {
            return Err(std::io::Error::other("cache directory identity changed"));
        }
        Ok(())
    }

    /// Opens a session directory just created, or `None` if a concurrent sweep took it first.
    fn claim_new(parent: Dir, name: OsString) -> std::io::Result<Option<Self>> {
        let mut directory = match Self::open(parent, name) {
            Ok(directory) => directory,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        match directory.try_claim() {
            Ok(true) => {}
            Ok(false) => return Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
        match directory.verify() {
            Ok(()) => Ok(Some(directory)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Locks the directory's claim file, which a sweep must win before it clears anything.
    /// The lock lasts as long as `self` and dies with the process.
    fn try_claim(&mut self) -> std::io::Result<bool> {
        let file = self
            .dir
            .open_with(
                CLAIM,
                cap_std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true),
            )?
            .into_std();
        match file.try_lock() {
            Ok(()) => {
                self.claim = Some(file);
                Ok(true)
            }
            Err(std::fs::TryLockError::WouldBlock) => Ok(false),
            Err(std::fs::TryLockError::Error(error)) => Err(error),
        }
    }

    /// Empties the directory and removes it. A held claim file goes last, while still locked.
    fn remove(self) -> std::io::Result<()> {
        self.clear()?;
        self.verify()?;
        if self.claim.is_some() {
            match self.dir.remove_file(CLAIM) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                removed => removed?,
            }
        }
        let (parent, name) = self.close();
        parent.remove_dir(name)
    }

    /// Closes every handle on the directory, which Windows needs before it removes one.
    fn close(self) -> (Dir, OsString) {
        let Self { parent, name, .. } = self;
        (parent, name)
    }

    /// Best-effort removal of stale token-named children. Never follows links
    /// and ignores every failure; directories a live session holds survive.
    fn sweep(&self) {
        let Ok(entries) = self.dir.entries() else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_str().is_some_and(is_session_token) {
                continue;
            }
            let Ok(metadata) = self.dir.symlink_metadata(&name) else {
                continue;
            };
            if reject_link(&metadata).is_err() || !metadata.is_dir() {
                continue;
            }
            let Ok(clone) = self.dir.try_clone() else {
                continue;
            };
            let Ok(mut child) = Self::open(clone, name) else {
                continue;
            };
            if child.try_claim().unwrap_or(false) {
                let _ = child.remove();
            }
        }
    }

    fn clear(&self) -> std::io::Result<()> {
        self.verify()?;
        for entry in self.dir.entries()? {
            let entry = entry?;
            let name = entry.file_name();
            if self.claim.is_some() && name == CLAIM {
                continue;
            }
            // On exFAT and FAT, macOS keeps a file's attributes in a `._` companion and
            // deletes it with the file, so an entry listed a moment ago may be gone already.
            let metadata = match self.dir.symlink_metadata(&name) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                metadata => metadata?,
            };
            reject_link(&metadata)?;
            if metadata.is_dir() {
                Self::open(self.dir.try_clone()?, name)?.remove()?;
            } else {
                match self.dir.remove_file(name) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    removed => removed?,
                }
            }
        }
        Ok(())
    }
}

fn reject_link(metadata: &Metadata) -> std::io::Result<()> {
    #[cfg(windows)]
    let reparse = {
        use cap_std::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let reparse = false;
    if metadata.is_symlink() || reparse {
        return Err(std::io::Error::other(TorrentError::Disk(DiskError::Io)));
    }
    Ok(())
}

fn session_token() -> Result<String, TorrentError> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).map_err(|_| TorrentError::Engine)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn is_session_token(name: &str) -> bool {
    name.len() == 16
        && name
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leftover(root: &Path, name: &str) -> PathBuf {
        let path = root.join(name);
        std::fs::create_dir_all(path.join("nested")).unwrap();
        std::fs::write(path.join("junk"), b"junk").unwrap();
        std::fs::write(path.join("nested").join("junk"), b"junk").unwrap();
        path
    }

    #[test]
    fn creates_root_and_removes_child_then_empty_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("cache");
        let owned = OwnedDir::create_session(&root, Sweep::First).unwrap();
        assert_eq!(owned.path.parent().unwrap(), root);
        assert!(is_session_token(
            owned.path.file_name().unwrap().to_str().unwrap()
        ));
        assert!(owned.path.is_dir());
        owned.remove().unwrap();
        assert!(!owned.path.exists());
        assert!(!root.exists());
    }

    #[test]
    fn linked_root_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("external");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("sentinel"), b"keep").unwrap();
        let stale = leftover(&target, "0123456789abcdef");
        let root = dir.path().join("cache");
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd.exe")
                .args(["/c", "mklink", "/J"])
                .arg(&root)
                .arg(&target)
                .output()
                .unwrap()
                .status
                .success()
        );
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &root).unwrap();
        assert!(OwnedDir::create_session(&root, Sweep::First).is_err());
        assert_eq!(std::fs::read(target.join("sentinel")).unwrap(), b"keep");
        assert!(stale.join("junk").exists());
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 2);
    }

    use proptest::prelude::*;

    #[derive(Clone, Debug)]
    enum Op {
        Create,
        /// The launch dies without removing its session.
        Crash(prop::sample::Index),
        Remove(prop::sample::Index),
        PlantStale(u8),
        PlantForeign(Foreign),
    }

    #[derive(Clone, Copy, Debug)]
    enum Foreign {
        UpperCaseDir,
        FifteenDigitDir,
        SeventeenDigitDir,
        NamedDir,
        TokenNamedFile,
        #[cfg(unix)]
        TokenNamedLink,
    }

    fn ops() -> impl Strategy<Value = Vec<Op>> {
        let foreign = prop::sample::select(vec![
            Foreign::UpperCaseDir,
            Foreign::FifteenDigitDir,
            Foreign::SeventeenDigitDir,
            Foreign::NamedDir,
            Foreign::TokenNamedFile,
            #[cfg(unix)]
            Foreign::TokenNamedLink,
        ]);
        let op = prop_oneof![
            4 => Just(Op::Create),
            2 => any::<prop::sample::Index>().prop_map(Op::Crash),
            2 => any::<prop::sample::Index>().prop_map(Op::Remove),
            2 => (0u8..4).prop_map(Op::PlantStale),
            2 => foreign.prop_map(Op::PlantForeign),
        ];
        prop::collection::vec(op, 1..24)
    }

    /// Plants an entry the sweep must leave alone and returns a path that exists only if it did.
    #[cfg_attr(not(unix), allow(unused_variables))]
    fn plant(root: &Path, outside: &Path, kind: Foreign) -> PathBuf {
        match kind {
            Foreign::UpperCaseDir => leftover(root, "ABCDEF0123456789").join("junk"),
            Foreign::FifteenDigitDir => leftover(root, "0123456789abcde").join("junk"),
            Foreign::SeventeenDigitDir => leftover(root, "0123456789abcdef0").join("junk"),
            Foreign::NamedDir => leftover(root, "keep-me").join("junk"),
            Foreign::TokenNamedFile => {
                let file = root.join("fedcba9876543210");
                std::fs::write(&file, b"file").unwrap();
                file
            }
            #[cfg(unix)]
            Foreign::TokenNamedLink => {
                let link = root.join("00000000000000ff");
                if link.symlink_metadata().is_err() {
                    std::os::unix::fs::symlink(outside, &link).unwrap();
                }
                link.join("sentinel")
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            cases: 32,
            ..ProptestConfig::default()
        })]

        /// Guards the sweep of dead launches' caches on a shared root (8fd1b4a95, 7911dd51d).
        #[test]
        fn a_sweep_removes_only_dead_sessions(mut ops in ops()) {
            ops.push(Op::Create);
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("cache");
            let outside = dir.path().join("outside");
            std::fs::create_dir(&outside).unwrap();
            std::fs::write(outside.join("sentinel"), b"keep").unwrap();
            let mut live: Vec<OwnedDir> = Vec::new();
            let mut stale: Vec<PathBuf> = Vec::new();
            let mut foreign: Vec<PathBuf> = Vec::new();
            for op in ops {
                match op {
                    Op::Create => {
                        let session = OwnedDir::create_session(&root, Sweep::First).unwrap();
                        prop_assert!(live.iter().all(|other| other.path != session.path));
                        std::fs::write(session.path.join("marker"), b"live").unwrap();
                        live.push(session);
                        for path in stale.drain(..) {
                            prop_assert!(!path.exists(), "stale {path:?} survived a sweep");
                        }
                    }
                    Op::Crash(index) if !live.is_empty() => {
                        let session = live.swap_remove(index.index(live.len()));
                        stale.push(session.path.clone());
                    }
                    Op::Remove(index) if !live.is_empty() => {
                        let session = live.swap_remove(index.index(live.len()));
                        session.remove().unwrap();
                        prop_assert!(!session.path.exists());
                    }
                    Op::Crash(_) | Op::Remove(_) => {}
                    Op::PlantStale(n) => {
                        stale.push(leftover(&root, &format!("{n:016x}")));
                    }
                    Op::PlantForeign(kind) => {
                        std::fs::create_dir_all(&root).unwrap();
                        foreign.push(plant(&root, &outside, kind));
                    }
                }
                for session in &live {
                    prop_assert!(
                        session.path.join("marker").exists(),
                        "live {:?} was swept",
                        session.path
                    );
                }
                for path in &foreign {
                    prop_assert!(path.exists(), "foreign {path:?} was removed");
                }
            }
        }
    }
}
