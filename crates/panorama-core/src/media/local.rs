//! Films that play from this computer's disk.
use super::fingerprint;
use crate::subtitle_sync::{
    Fingerprint,
    embedded::{EmbeddedTrack, Unreadable, read_index},
};
use bytes::Bytes;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::PathBuf,
    time::{Duration, Instant, UNIX_EPOCH},
};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

/// The longest reading a film's index may take, as from a drive on the network.
const INDEX_WAIT: Duration = Duration::from_secs(30);
/// A drive that stopped answering keeps the thread that reads from it. Asking again waits for
/// that one rather than losing another.
static INDEX_TURN: Semaphore = Semaphore::const_new(1);

/// When the lines of the film's own subtitles show. Dropping the future stops the reading.
pub async fn own_subtitles(path: PathBuf) -> Result<Vec<EmbeddedTrack>, Unreadable> {
    let stop = CancellationToken::new();
    let _wanted = stop.clone().drop_guard();
    let runtime = tokio::runtime::Handle::current();
    in_turn(&INDEX_TURN, INDEX_WAIT, move || {
        if stop.is_cancelled() {
            return Err(Unreadable::NotHeld);
        }
        let file = File::open(&path).map_err(|_| Unreadable::NotHeld)?;
        let about = file.metadata().map_err(|_| Unreadable::NotHeld)?;
        if !about.is_file() {
            return Err(Unreadable::NotHeld);
        }
        let started = Instant::now();
        runtime.block_on(read_index(about.len(), |range| {
            let late = stop.is_cancelled() || started.elapsed() > INDEX_WAIT;
            std::future::ready(if late { None } else { read_at(&file, range) })
        }))
    })
    .await
}

/// Reads on a thread of its own once `turn` is free, all within `wait`. A read that never comes
/// back is left behind and keeps its turn.
async fn in_turn<T: Send + 'static>(
    turn: &'static Semaphore,
    wait: Duration,
    read: impl FnOnce() -> Result<T, Unreadable> + Send + 'static,
) -> Result<T, Unreadable> {
    let reading = async {
        let turn = turn.acquire().await.map_err(|_| Unreadable::NotHeld)?;
        tokio::task::spawn_blocking(move || {
            let _turn = turn;
            read()
        })
        .await
        .unwrap_or(Err(Unreadable::Malformed))
    };
    tokio::time::timeout(wait, reading)
        .await
        .unwrap_or(Err(Unreadable::NotHeld))
}

fn read_at(mut file: &File, range: Range<u64>) -> Option<Bytes> {
    let mut bytes = vec![0; usize::try_from(range.end - range.start).ok()?];
    file.seek(SeekFrom::Start(range.start)).ok()?;
    file.read_exact(&mut bytes).ok()?;
    Some(bytes.into())
}

/// Tells this film file, as it is now, from any other.
pub async fn identity(path: PathBuf) -> Option<Fingerprint> {
    tokio::task::spawn_blocking(move || {
        let path = path.canonicalize().ok()?;
        let about = path.metadata().ok().filter(|about| about.is_file())?;
        let changed = about.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(fingerprint(&[
            b"file",
            &about.len().to_le_bytes(),
            &changed.as_nanos().to_le_bytes(),
            path.as_os_str().as_encoded_bytes(),
        ]))
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subtitle_sync::embedded::tests::matroska::Film;

    #[tokio::test]
    async fn a_film_on_disk_says_when_its_own_subtitles_show() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("film.mkv");
        let film = Film::new(&[(2, 1_000, Some(400)), (2, 9_000, Some(400))]);
        std::fs::write(&path, film.write()).unwrap();
        let tracks = own_subtitles(path.clone()).await.unwrap();
        assert_eq!(tracks[0].cues.cues().len(), 2);

        std::fs::write(&path, b"neither Matroska nor MP4").unwrap();
        assert_eq!(own_subtitles(path).await, Err(Unreadable::Format));
        for unreadable in [dir.path().join("gone.mkv"), dir.path().to_owned()] {
            assert_eq!(own_subtitles(unreadable).await, Err(Unreadable::NotHeld));
        }
    }

    #[tokio::test]
    async fn a_drive_that_stops_answering_is_given_up_on_and_takes_one_thread_at_most() {
        static TURN: Semaphore = Semaphore::const_new(1);
        const SOON: Duration = Duration::from_millis(50);
        let (answer, stuck) = std::sync::mpsc::channel::<()>();
        let hung = in_turn(&TURN, SOON, move || {
            let _ = stuck.recv();
            Ok(1)
        });
        assert_eq!(hung.await, Err(Unreadable::NotHeld));
        let (asked, begun) = std::sync::mpsc::channel();
        let again = in_turn(&TURN, SOON, move || {
            let _ = asked.send(());
            Ok(2)
        });
        assert_eq!(again.await, Err(Unreadable::NotHeld));
        assert!(begun.try_recv().is_err(), "never started");
        answer.send(()).unwrap();
        let later = in_turn(&TURN, Duration::from_secs(20), || Ok(3));
        assert_eq!(later.await, Ok(3), "once it answers");
    }

    #[tokio::test]
    async fn a_film_file_is_another_once_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (one, other) = (dir.path().join("a.mkv"), dir.path().join("b.mkv"));
        std::fs::write(&one, b"film").unwrap();
        std::fs::write(&other, b"film").unwrap();
        let first = identity(one.clone()).await;
        assert!(first.is_some());
        assert_eq!(identity(one.clone()).await, first);
        assert_ne!(identity(other).await, first);
        std::fs::write(&one, b"another cut").unwrap();
        assert_ne!(identity(one).await, first);
        assert_eq!(identity(dir.path().to_owned()).await, None);
    }
}
