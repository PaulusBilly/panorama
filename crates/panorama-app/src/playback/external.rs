//! The external player gets only the current local stream. Panorama owns the lease until
//! the dedicated VLC instance exits or the user leaves the player.
use super::{
    backend::{Backend, close},
    selection::PlaybackSelection,
};
use futures::channel::mpsc::UnboundedSender;
use panorama_core::torrent::CancellationToken;
use std::{
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};

#[derive(Clone, Copy, PartialEq)]
pub enum Status {
    Opening,
    Playing,
    Failed,
    Finished,
}

fn vlc() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let candidates = vec![PathBuf::from("/Applications/VLC.app/Contents/MacOS/VLC")];
    #[cfg(windows)]
    let candidates: Vec<_> = ["ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|root| PathBuf::from(root).join(r"VideoLAN\VLC\vlc.exe"))
        .collect();
    #[cfg(not(any(windows, target_os = "macos")))]
    let candidates = vec![PathBuf::from("/usr/bin/vlc")];
    candidates.into_iter().find(|path| path.is_file())
}

fn local(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| {
        url.scheme() == "http"
            && url.host_str() == Some("127.0.0.1")
            && url.port().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && (url.path().starts_with("/media/") || url.path().starts_with("/torrent/"))
    })
}

pub async fn play(
    backend: Arc<dyn Backend>,
    selection: PlaybackSelection,
    cancel: CancellationToken,
    events: UnboundedSender<Status>,
) {
    let Some(path) = tokio::task::spawn_blocking(vlc).await.ok().flatten() else {
        let _ = events.unbounded_send(Status::Failed);
        return;
    };
    let start = selection.start.seconds();
    let Ok(active) = backend.resolve_local(selection, cancel.clone()).await else {
        let _ = events.unbounded_send(Status::Failed);
        return;
    };
    let mut success = false;
    if let Some(url) = active
        .local_stream()
        .filter(|url| local(url) && !cancel.is_cancelled())
        && let Ok(mut child) = Command::new(path)
            .args(["--no-one-instance", "--play-and-exit", "--no-media-library"])
            .arg(format!("--start-time={start}"))
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    {
        let _ = events.unbounded_send(Status::Playing);
        // VLC is stopped and reaped whenever it is not watched to its exit.
        let stop = |mut child: std::process::Child| {
            tokio::task::spawn_blocking(move || {
                let _ = child.kill();
                let _ = child.wait();
            });
        };
        loop {
            match child.try_wait() {
                Ok(Some(exit)) => {
                    success = exit.success();
                    break;
                }
                Err(_) => {
                    stop(child);
                    break;
                }
                Ok(None) => {}
            }
            tokio::select! {
                _ = cancel.cancelled() => {
                    stop(child);
                    break;
                }
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
        }
    }
    close(active).await;
    let _ = events.unbounded_send(if success {
        Status::Finished
    } else {
        Status::Failed
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_panorama_loopback_streams_can_be_handed_off() {
        assert!(local("http://127.0.0.1:5000/media/example"));
        assert!(local("http://127.0.0.1:5000/torrent/example"));
        assert!(!local("https://example.org:5000/media/example"));
        assert!(!local("http://127.0.0.1:5000/media/example?key=example"));
        assert!(!local("file:///tmp/movie"));
    }
}
