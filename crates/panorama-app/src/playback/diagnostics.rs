use panorama_core::media::proxy::MediaProxyEvent;
use std::{
    fs::OpenOptions,
    io::Write,
    path::PathBuf,
    sync::mpsc::{SyncSender, sync_channel},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone)]
pub(super) struct Diagnostics(SyncSender<String>);

impl Diagnostics {
    pub(super) fn start(directory: PathBuf) -> Option<Self> {
        let (tx, rx) = sync_channel::<String>(64);
        std::thread::Builder::new()
            .name("playback-stats".into())
            .spawn(move || {
                let path = directory.join("playback.log");
                while let Ok(line) = rx.recv() {
                    let mut options = OpenOptions::new();
                    options.create(true).write(true);
                    if path.metadata().is_ok_and(|m| m.len() >= 512 * 1024) {
                        options.truncate(true);
                    } else {
                        options.append(true);
                    }
                    if let Ok(mut file) = options.open(&path) {
                        let now = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default();
                        let _ = writeln!(file, "{} {line}", now.as_millis());
                    }
                }
            })
            .ok()?;
        Some(Self(tx))
    }

    pub(super) fn proxy(&self, event: MediaProxyEvent) {
        let line = match event {
            MediaProxyEvent::Probe {
                result, status, ms, ..
            } => format!("probe={result:?} status={status:?} ms={ms}"),
            MediaProxyEvent::RangeRetry {
                attempt,
                status,
                stalled,
                parallel,
                ..
            } => format!("retry={attempt} status={status:?} stalled={stalled} parallel={parallel}"),
            MediaProxyEvent::Reconnecting => "reconnecting".to_owned(),
            MediaProxyEvent::Reconnected { ms } => format!("reconnected ms={ms}"),
            MediaProxyEvent::Refreshed {
                renewed,
                links,
                same,
                status,
                ms,
            } => format!(
                "refresh={} links={links} same_link={same} status={status:?} ms={ms}",
                if renewed { "renewed" } else { "failed" }
            ),
            // Said once a play takes it over; the probe's line before it was no wait then.
            MediaProxyEvent::Warm { ready, .. } => format!("preloaded ready={ready}"),
        };
        let _ = self.0.try_send(line);
    }

    pub(super) fn sample(
        &self,
        cache: &panorama_mpv::CacheState,
        link: super::health::LinkHealth,
        parallel: usize,
        target_seconds: u32,
    ) {
        let _ = self.0.try_send(format!(
            "buffer_s={:.1?} buffering={} source_mbps={:.1?} download_mbps={:.1?} parallel={parallel} target_s={target_seconds} paused={} demanded={:?}",
            cache.buffered_seconds, cache.buffering, link.source_mbps, link.download_mbps, cache.paused, link.transfer_demanded,
        ));
    }

    /// The path an HTTP source took to the player.
    pub(super) fn transport(&self, path: &str) {
        let _ = self.0.try_send(format!("transport={path}"));
    }

    pub(super) fn drawing(
        &self,
        setup: super::picture::Setup,
        detail: crate::performance::Detail,
        buffer: u64,
    ) {
        let _ = self.0.try_send(format!(
            "renderer={} detail={detail:?} hardware_allowed={} buffer_limit_mib={}",
            setup.renderer.mpv(),
            setup.hardware,
            buffer >> 20,
        ));
    }

    pub(super) fn buffer_limit(&self, bytes: u64) {
        let _ = self.0.try_send(format!("buffer_limit_mib={}", bytes >> 20));
    }

    /// The player gives up on this source because its link is dead.
    pub(super) fn moving_on(&self) {
        let _ = self
            .0
            .try_send("link dead, trying the next source".to_owned());
    }

    pub(super) fn hardware(&self, accelerated: bool) {
        let _ = self.0.try_send(format!("hardware_decode={accelerated}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn records_only_the_approved_proxy_fields() {
        let (tx, rx) = sync_channel(2);
        let stats = Diagnostics(tx);
        stats.proxy(MediaProxyEvent::RangeRetry {
            index: 123456,
            attempt: 2,
            status: Some(429),
            stalled: false,
            parallel: 2,
        });
        assert_eq!(
            rx.try_recv().unwrap(),
            "retry=2 status=Some(429) stalled=false parallel=2"
        );
        stats.proxy(MediaProxyEvent::Probe {
            result: panorama_core::media::proxy::ProbeResult::Failed,
            status: None,
            ms: 20,
            error: Some(panorama_core::media::MediaError::Representation("private")),
        });
        assert_eq!(rx.try_recv().unwrap(), "probe=Failed status=None ms=20");
        stats.proxy(MediaProxyEvent::Refreshed {
            renewed: false,
            links: 2,
            same: true,
            status: Some(400),
            ms: 2500,
        });
        assert_eq!(
            rx.try_recv().unwrap(),
            "refresh=failed links=2 same_link=true status=Some(400) ms=2500"
        );
    }
}
