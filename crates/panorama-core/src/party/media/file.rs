//! The file the host picked, read a chunk at a time.
use std::{
    fmt,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    sync::{Arc, Mutex},
    time::SystemTime,
};

use bytes::Bytes;

use super::{CHUNK, chunk_len, wire::MAX_SIZE};
use crate::media::lock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileError {
    /// Missing, or not allowed to be read.
    Open,
    /// A folder, a device, or an empty or impossibly large file.
    NotAVideo,
    Read,
    /// Saved over since it was picked, so its chunks no longer belong together.
    Changed,
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Open => "Could not open the file",
            Self::NotAVideo => "Not a file that can be streamed",
            Self::Read => "Could not read the file",
            Self::Changed => "The file changed while it was shared",
        })
    }
}

impl std::error::Error for FileError {}

/// Held open for as long as it is shared, so renaming or replacing it changes nothing.
#[derive(Clone)]
pub struct SharedFile {
    file: Arc<Mutex<File>>,
    size: u64,
    modified: Option<SystemTime>,
}

impl fmt::Debug for SharedFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SharedFile({} bytes)", self.size)
    }
}

impl SharedFile {
    /// Blocks on the disk.
    pub fn open(path: &Path) -> Result<Self, FileError> {
        // Asked before opening: opening a pipe would wait for whoever writes to it.
        if !std::fs::metadata(path)
            .map_err(|_| FileError::Open)?
            .is_file()
        {
            return Err(FileError::NotAVideo);
        }
        let file = File::open(path).map_err(|_| FileError::Open)?;
        let meta = file.metadata().map_err(|_| FileError::Open)?;
        if !meta.is_file() || !(1..=MAX_SIZE).contains(&meta.len()) {
            return Err(FileError::NotAVideo);
        }
        Ok(Self {
            size: meta.len(),
            modified: meta.modified().ok(),
            file: Arc::new(Mutex::new(file)),
        })
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// Blocks on the disk. Checks afterwards that the file is still the one that was picked, so
    /// bytes read halfway through a save are never handed out.
    pub(super) fn read(&self, index: u64) -> Result<Bytes, FileError> {
        let len = chunk_len(self.size, index).ok_or(FileError::Read)?;
        let mut bytes = vec![0; len];
        let mut file = lock(&self.file);
        let read = file
            .seek(SeekFrom::Start(index * CHUNK))
            .and_then(|_| file.read_exact(&mut bytes));
        let meta = file.metadata().map_err(|_| FileError::Read)?;
        if meta.len() != self.size || meta.modified().ok() != self.modified {
            return Err(FileError::Changed);
        }
        read.map_err(|error: io::Error| match error.kind() {
            io::ErrorKind::UnexpectedEof => FileError::Changed,
            _ => FileError::Read,
        })?;
        Ok(bytes.into())
    }
}

#[cfg(test)]
impl SharedFile {
    /// Every read waits until what this returns is dropped, as on a disk that has to spin up.
    pub(super) fn stall(&self) -> std::sync::mpsc::Sender<()> {
        let (wake, over) = std::sync::mpsc::channel();
        let (held, asleep) = std::sync::mpsc::channel();
        let file = self.file.clone();
        std::thread::spawn(move || {
            let _file = lock(&file);
            let _ = held.send(());
            let _ = over.recv();
        });
        asleep.recv().unwrap();
        wake
    }
}
