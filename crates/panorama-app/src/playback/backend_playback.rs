use super::{
    super::{
        subtitle_files::{Desk, Downloads, Fetch, deliver},
        subtitle_timing::{Check, Known, Timing, text_of},
    },
    *,
};
use crate::{performance::Detail, services::Job};
use futures::FutureExt;
use panorama_core::{
    addons::SubtitleSource,
    media::{fetch::MediaFetch, local},
    subtitle_sync::{
        Fingerprint,
        embedded::{EmbeddedTrack, Unreadable},
    },
};
use std::{cell::RefCell, collections::HashMap};

/// Seconds left to play at which the film needs the network to itself.
const LOW_BUFFER: f64 = 6.0;
/// Reports this soon after a seek may still describe the old position.
const SEEK_SETTLE: Duration = Duration::from_secs(1);

pub(super) enum Transport {
    File,
    Http(SessionHandle),
    Torrent(TorrentStream),
}

pub(super) struct NativePlayback {
    pub(super) library: MpvLibrary,
    pub(super) setup: Setup,
    pub(super) detail: Detail,
    /// Draw without the presentation some graphics drivers get wrong.
    pub(super) compatible_video: bool,
    /// mpv's forward buffer limit, followed while the video plays.
    pub(super) video_buffer: u64,
    /// The forward and backward limits the player last took.
    pub(super) buffer_limits: Option<(u64, u64)>,
    /// Whether the longer wait after a stall applies yet.
    pub(super) opening: super::super::opening::Opening,
    /// How long that wait is.
    pub(super) refill: std::cell::Cell<super::super::refill::Refill>,
    pub(super) services: std::sync::Weak<crate::services::Services>,
    pub(super) device: crate::device::Device,
    /// Directory holding the Aspekta faces for libass; `None` falls back to system fonts.
    pub(super) fonts: Option<PathBuf>,
    /// Where compiled shaders are kept between launches; `None` compiles them every time.
    pub(super) shaders: Option<PathBuf>,
    pub(super) url: String,
    pub(super) transport: Transport,
    pub(super) player: Option<Player>,
    pub(super) events: Option<mpsc::Receiver<PlayerEvent>>,
    /// Told about each of those events.
    pub(super) wake: Option<Arc<tokio::sync::Notify>>,
    pub(super) cancel: CancellationToken,
    pub(super) shutdown: bool,
    pub(super) diagnostics: bool,
    pub(super) stats: Option<super::super::diagnostics::Diagnostics>,
    pub(super) record: super::super::report::Recorder,
    pub(super) last_sample: std::cell::Cell<Option<(u64, bool)>>,
    pub(super) pending_seek: Option<f64>,
    pub(super) reported_time: bool,
    pub(super) close_started: Option<tokio::time::Instant>,
    /// The output properties the player has.
    pub(super) output: super::super::output::Applied,
    /// Subtitle files waiting for the file to load; mpv refuses tracks before then.
    pub(super) subtitles_due: Vec<panorama_core::addons::SubtitleSource>,
    /// The file has loaded (its track list arrived), so subtitle files can be added.
    pub(super) file_loaded: bool,
    /// Corrected copies of the addons' subtitles.
    pub(super) timings: super::super::subtitle_timing::Timings,
    /// The addons' subtitles on their way, when the proxy is to serve them.
    pub(super) downloads: Downloads,
    /// The proxy's token for each of those mpv has.
    pub(super) served: RefCell<HashMap<u64, String>>,
    /// Finding out which film this is, once it has loaded.
    pub(super) recognising: Option<Job<Option<Fingerprint>>>,
    pub(super) corrected: super::super::subtitle_timing::SharedHistory,
    /// Downloads subtitles; built on first use and shared by every source.
    pub(super) client: Arc<OnceCell<Arc<HttpMediaFetch>>>,
    /// Tells the other clients how much of the network playing needs; `None` for a file.
    pub(super) network: Option<Play>,
    /// Whether the torrent downloads at a limit, and when a seek last lifted it. `None` when
    /// limits are switched off.
    pub(super) torrent_pace: Option<std::cell::Cell<TorrentPace>>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct TorrentPace {
    limited: bool,
    sought: Option<tokio::time::Instant>,
}

/// Builds the client on first use.
fn client(cell: &Arc<OnceCell<Arc<HttpMediaFetch>>>) -> BoxFuture<'static, Fetch> {
    let cell = cell.clone();
    Box::pin(async move {
        let client = cell
            .get_or_try_init(|| async { HttpMediaFetch::new().map(Arc::new) })
            .await
            .ok()?;
        Some(client.clone() as Arc<dyn MediaFetch>)
    })
}

/// mpv, with the proxy the film plays through if there is one.
fn desk<'a>(
    player: &'a Player,
    transport: &'a Transport,
    served: &'a RefCell<HashMap<u64, String>>,
) -> Desk<'a> {
    let session = match transport {
        Transport::Http(session) => Some(session),
        _ => None,
    };
    Desk {
        player,
        session,
        served,
    }
}

impl Transport {
    /// Reads the film's own subtitles. `None` where only mpv reads the film.
    fn own_subtitles(
        &self,
        url: &str,
    ) -> Option<BoxFuture<'static, Result<Vec<EmbeddedTrack>, Unreadable>>> {
        match self {
            Self::File => Some(local::own_subtitles(url.into()).boxed()),
            Self::Http(session) => Some(session.own_subtitles().boxed()),
            Self::Torrent(stream) => Some(stream.own_subtitles().boxed()),
        }
    }

    /// What tells this film from any other, where its subtitles can be corrected.
    fn identity(&self, url: &str) -> Option<BoxFuture<'static, Option<Fingerprint>>> {
        match self {
            Self::File => Some(local::identity(url.into()).boxed()),
            Self::Http(session) => Some(session.identity().boxed()),
            Self::Torrent(stream) => Some(std::future::ready(Some(stream.identity())).boxed()),
        }
    }
}

impl NativePlayback {
    fn add_due_subtitles(&mut self) {
        let Some(player) = self.player.as_ref().filter(|_| self.file_loaded) else {
            return;
        };
        let due = self.subtitles_due.drain(..);
        if matches!(self.transport, Transport::Http(_)) {
            self.downloads.add(due);
            return;
        }
        for file in due {
            // One refused file (a bad URL) never stops the rest.
            if let Ok(source) = player.add_subtitle(file.url.as_str(), &file.addon, &file.lang) {
                self.timings.added(source, file);
            }
        }
    }

    /// Hands mpv the subtitles that finished downloading. One that couldn't be had this way, as
    /// from an addon on this computer, mpv is left to fetch as it would without the proxy.
    /// Returns the sources of those that won't come at all.
    fn add_downloaded_subtitles(&mut self) -> Vec<u64> {
        let Some(player) = &self.player else {
            return Vec::new();
        };
        let desk = desk(player, &self.transport, &self.served);
        let source_of = |file: &SubtitleSource| panorama_mpv::subtitle_source(file.url.as_str());
        let done = self.downloads.poll(
            |file| text_of(&self.corrected, source_of(file)),
            || client(&self.client),
        );
        let mut failed = Vec::new();
        for (file, downloaded) in done {
            let original = source_of(&file);
            let (title, lang) = (&file.addon, &file.lang);
            let added = deliver(
                downloaded,
                |held| desk.serve(held.bytes.clone(), title, lang),
                || player.add_subtitle(file.url.as_str(), title, lang).ok(),
            );
            match added {
                Some((source, held)) => self.timings.serving(source, original, file, held),
                None => failed.push(original),
            }
        }
        failed
    }

    /// Finds out which film plays once it has loaded, for the corrections made to it before.
    fn recognise(&mut self) {
        if let Some(job) = &mut self.recognising
            && let Some(film) = (&mut job.0).now_or_never()
        {
            self.recognising = None;
            if let Ok(Some(film)) = film {
                self.timings.recognise(Known {
                    history: self.corrected.clone(),
                    film,
                });
            }
        }
    }

    /// Has mpv hold what the source needs before it plays on after a stall.
    fn give_refill(&self) {
        let mut refill = self.refill.get();
        let due = refill.due(self.device.resume_wait());
        self.refill.set(refill);
        if let (Some(player), Some(wait)) = (&self.player, due) {
            let _ = player.set_property("cache-pause-wait", wait);
        }
    }

    /// Low memory, or its return, changes how much the player may hold, and so does the proxy
    /// keeping the film on disk.
    fn follow_buffer(&mut self) {
        let (Some(player), Some(services)) = (&self.player, self.services.upgrade()) else {
            return;
        };
        let on_disk =
            matches!(&self.transport, Transport::Http(session) if session.stats().on_disk);
        let full = services.performance.decision().video_buffer();
        let (limit, behind) = buffer_limits(video_buffer(&self.transport, full), on_disk);
        if self.buffer_limits == Some((limit, behind))
            || player.set_buffer_limits(limit, behind).is_err()
        {
            return;
        }
        self.buffer_limits = Some((limit, behind));
        if limit != self.video_buffer {
            self.video_buffer = limit;
            self.record.buffer_limit(limit);
            if let Some(log) = &self.stats {
                log.buffer_limit(limit);
            }
        }
    }
}

impl Playback for NativePlayback {
    fn setup(&mut self, recovery: Recovery) -> Setup {
        self.setup = recovery.apply(self.setup);
        self.setup
    }
    fn local_stream(&self) -> Option<&str> {
        // A direct URL is the provider's own, never a loopback one to hand out.
        matches!(self.transport, Transport::Http(_) | Transport::Torrent(_)).then_some(&self.url)
    }
    fn load(
        &mut self,
        window: Option<RawWindow>,
        volume: u8,
        muted: bool,
        paused: bool,
        start: Option<f64>,
    ) -> Result<(), PlaybackError> {
        if let Some(log) = &self.stats {
            log.drawing(self.setup, self.detail, self.video_buffer);
        }
        let mut player = self
            .library
            .create(PlayerOptions {
                wid: window,
                extra: init_options(
                    self.fonts.as_deref(),
                    self.shaders.as_deref(),
                    self.setup.hardware,
                )
                .into_iter()
                .chain(draw_options(self.setup, self.detail, self.video_buffer))
                .chain(flip_option(self.compatible_video, cfg!(windows)))
                .chain(self.device.mpv())
                .chain([(
                    "cache-pause-wait".to_owned(),
                    self.device.start_wait().to_string(),
                )])
                .chain(
                    read_options(&self.transport)
                        .iter()
                        .map(|&(name, value)| (name.into(), value.into())),
                )
                .collect(),
            })
            .map_err(PlaybackError::from)?;
        self.events = Some(player.events().map_err(PlaybackError::from)?);
        if let Some(wake) = self.wake.clone() {
            player.on_event(move || wake.notify_one());
        }
        player
            .set_volume(volume.min(100).into())
            .map_err(PlaybackError::from)?;
        player
            .set_property("mute", muted)
            .map_err(PlaybackError::from)?;
        player.set_pause(paused).map_err(PlaybackError::from)?;
        player
            .load_at(&self.url, start)
            .map_err(PlaybackError::from)?;
        self.player = Some(player);
        self.output = Default::default();
        self.record
            .started(self.setup, self.detail == Detail::Fast, self.video_buffer);
        Ok(())
    }

    fn command(&mut self, command: &Command) -> Result<(), PlaybackError> {
        let Some(player) = &self.player else {
            return Ok(());
        };
        if let Command::Seek(seconds) = command {
            self.pending_seek = Some(*seconds);
        }
        let seeks = matches!(command, Command::Seek(_) | Command::SeekRelative(_));
        if seeks {
            self.opening.restart();
            // Queued ahead of the seek, which mpv then waits less after.
            let _ = player.set_property("cache-pause-wait", self.device.start_wait());
            self.refill.update(|mut refill| {
                refill.overruled();
                refill
            });
        }
        if seeks && let Some(network) = &self.network {
            network.report(Need::Urgent);
            if let (Transport::Torrent(stream), Some(pace)) = (&self.transport, &self.torrent_pace)
            {
                stream.set_download_limit(None);
                pace.set(TorrentPace {
                    limited: false,
                    sought: Some(tokio::time::Instant::now()),
                });
            }
        }
        if let Command::AddSubtitles(files) = command {
            self.subtitles_due.extend(files.iter().cloned());
            self.add_due_subtitles();
            return Ok(());
        }
        let desk = desk(player, &self.transport, &self.served);
        match command {
            Command::InParty(on) => {
                self.refill.update(|mut refill| {
                    refill.set_in_party(*on);
                    refill
                });
                Ok(())
            }
            Command::Background(background) => {
                if let Transport::Http(session) = &self.transport {
                    session.set_background(*background);
                }
                Ok(())
            }
            Command::SetPaused(paused) => player.set_pause(*paused),
            Command::TogglePause => player.toggle_pause(),
            Command::Seek(seconds) => player.seek(*seconds, SeekMode::Absolute),
            Command::SeekRelative(seconds) => player.seek(*seconds, SeekMode::Relative),
            Command::SetVolume(volume) => player.set_volume((*volume).min(100).into()),
            Command::Sound(sound) => player.set_processing(sound.night, sound.boost),
            Command::SetMuted(muted) => player.set_property("mute", *muted),
            Command::SetAudioDelay(ms) => {
                player.set_property("audio-delay", f64::from(*ms) / 1000.)
            }
            Command::SetSpeed(speed) => player.set_property("speed", *speed),
            Command::SelectAudio(id) => player.set_audio_track(Some(*id)),
            Command::SelectSubtitle(id) => self.timings.select(&desk, *id),
            Command::MatchTiming(id) => {
                let own = self.transport.own_subtitles(&self.url);
                let fetch = client(&self.client);
                self.timings.check(&desk, *id, |original| {
                    Some(Check::start(fetch, original, own?))
                });
                Ok(())
            }
            Command::UndoTiming(id) => {
                self.timings.undo(&desk, *id);
                Ok(())
            }
            Command::Subtitles(setup) => {
                self.timings.set_up(&desk, setup);
                player
                    .set_property("sub-visibility", setup.mpv_visible)
                    .and_then(|()| player.set_subtitle_style(setup.style.clone()))
            }
            Command::Listen(on) => player.listen(*on),
            Command::Output(properties) => (self.output.changes(properties))
                .iter()
                .try_for_each(|(name, value)| player.set_property(name, value.as_str())),
            _ => Ok(()),
        }
        .map_err(PlaybackError::from)
    }

    fn wake_with(&mut self, wake: Arc<tokio::sync::Notify>) {
        self.wake = Some(wake);
    }

    fn busy(&self) -> bool {
        self.recognising.is_some() || self.downloads.busy() || self.timings.checking()
    }

    fn events(&mut self) -> Vec<PlayerEvent> {
        let mut events: Vec<_> = self
            .events
            .as_ref()
            .map(|events| events.try_iter().collect())
            .unwrap_or_default();
        self.recognise();
        let failed = self.add_downloaded_subtitles();
        if let Some(player) = &self.player {
            let desk = desk(player, &self.transport, &self.served);
            self.timings.poll(&desk);
            events.retain_mut(|event| match event {
                PlayerEvent::SubtitleFailed { source } => {
                    let copy = self.timings.failed(&desk, *source);
                    *source = self.timings.original(*source);
                    !copy
                }
                PlayerEvent::TrackList(tracks) => {
                    *tracks = self.timings.tracks(&desk, std::mem::take(tracks));
                    true
                }
                _ => true,
            });
        }
        // Whoever waits for these to load would otherwise wait on.
        events.extend(
            failed
                .into_iter()
                .map(|source| PlayerEvent::SubtitleFailed { source }),
        );
        if !self.file_loaded
            && events
                .iter()
                .any(|event| matches!(event, PlayerEvent::TrackList(tracks) if !tracks.is_empty()))
        {
            self.file_loaded = true;
            self.recognising = self
                .transport
                .identity(&self.url)
                .map(|film| Job(tokio::spawn(film)));
            self.add_due_subtitles();
        }
        if events
            .iter()
            .any(|event| matches!(event, PlayerEvent::DemuxerCacheState(_)))
        {
            self.follow_buffer();
        }
        for event in &events {
            if self.opening.under_way(event) {
                self.give_refill();
            }
            if *event == PlayerEvent::Shutdown {
                self.shutdown = true;
            }
            if let (Some(log), PlayerEvent::HwdecCurrent(value)) = (&self.stats, event) {
                log.hardware(
                    value
                        .as_deref()
                        .is_some_and(|v| !matches!(v, "" | "no" | "none")),
                );
            }
            if !self.diagnostics {
                continue;
            }
            if let PlayerEvent::TimePos(Some(seconds)) = event
                && seconds.is_finite()
                && *seconds >= 0.0
                && !self.reported_time
            {
                self.reported_time = true;
                crate::debug::log("player file ready".into());
            }
            match event {
                PlayerEvent::HwdecCurrent(value) => {
                    let value = value
                        .as_deref()
                        .filter(|value| {
                            matches!(
                                *value,
                                "d3d11va"
                                    | "d3d11va-copy"
                                    | "dxva2"
                                    | "dxva2-copy"
                                    | "nvdec"
                                    | "nvdec-copy"
                                    | "videotoolbox"
                                    | "videotoolbox-copy"
                                    | "auto"
                                    | "no"
                            )
                        })
                        .unwrap_or("none");
                    crate::debug::log(format!("player hwdec-current={value}"));
                }
                PlayerEvent::TimePos(Some(time))
                    if self
                        .pending_seek
                        .is_some_and(|target| (*time - target).abs() < 3.0) =>
                {
                    self.pending_seek = None;
                    crate::debug::log("player seek confirmed".into());
                }
                PlayerEvent::Error(error) => crate::debug::log(format!("player error={error:?}")),
                _ => {}
            }
        }
        events
    }

    fn cache(&self, cache: &CacheState, now_ms: u64, duration: Option<f64>) -> Option<LinkHealth> {
        if let (Transport::Torrent(stream), Some(pace)) = (&self.transport, &self.torrent_pace) {
            let mut now = pace.get();
            let settled = now.sought.is_none_or(|at| at.elapsed() >= SEEK_SETTLE);
            let limit = settled
                .then(|| torrent_limit(cache, stream.file_size, duration, now.limited))
                .flatten();
            stream.set_download_limit(limit);
            now.limited = limit.is_some();
            pace.set(now);
        }
        let proxied = match &self.transport {
            Transport::Http(session) => Some((session, session.stats())),
            _ => None,
        };
        let source_mbps = (proxied.as_ref())
            .and_then(|(_, stats)| stats.size_bytes)
            .zip(duration)
            .filter(|(_, duration)| *duration > 0.0)
            .map(|(bytes, duration)| bytes as f64 * 8.0 / duration / 1_000_000.0);
        let Some((session, stats)) = proxied else {
            let need = network_need(cache, 0.0, duration);
            if let Transport::Torrent(stream) = &self.transport {
                stream.set_strained(need == Need::Urgent);
            }
            if let Some(network) = &self.network {
                network.report(need);
            }
            return None;
        };
        let download_mbps = stats.download_mbps.or(cache
            .input_bytes_per_second
            .map(|rate| rate * 8.0 / 1_000_000.0));
        session.set_read_ahead(BufferingSample {
            now_ms,
            buffered_seconds: cache.buffered_seconds,
            source_mbps,
            download_mbps,
            transfer_demanded: stats.transfer_demanded,
            buffering: cache.buffering,
            paused: cache.paused,
            playback_speed: cache.playback_speed,
            throttled: stats.parallel == 0,
        });
        let mut refill = self.refill.get();
        refill.measured(download_mbps, source_mbps, stats.transfer_demanded);
        self.refill.set(refill);
        if !self.opening.starting() {
            self.give_refill();
        }
        // Asked for after the sample, which measures it. Until a seek lands it may still be
        // what followed the old position.
        let held_seconds = source_mbps
            .filter(|rate| *rate > 0.0 && !self.opening.seeking())
            .map_or(0.0, |rate| {
                session.stats().held_bytes as f64 * 8.0 / rate / 1_000_000.0
            });
        if let Some(network) = &self.network {
            network.report(network_need(cache, held_seconds, duration));
        }
        let link = LinkHealth {
            source_mbps,
            download_mbps,
            // mpv can be reading cached bytes at local disk speed.
            transfer_demanded: Some(stats.transfer_demanded && stats.download_mbps.is_some()),
            held_seconds,
            wait_for: Some(if self.opening.starting() {
                self.device.start_wait()
            } else {
                refill.wait(self.device.resume_wait())
            }),
        };
        if let Some(log) = &self.stats
            && self.last_sample.get().is_none_or(|(last, stalled)| {
                stalled != cache.buffering || now_ms.saturating_sub(last) >= 10_000
            })
        {
            log.sample(cache, link, stats.parallel, stats.target_ahead_seconds);
            self.record.parallel(stats.parallel);
            self.last_sample.set(Some((now_ms, cache.buffering)));
        }
        Some(link)
    }

    fn error(&self) -> Option<PlaybackError> {
        match &self.transport {
            Transport::Http(session) => session.stats().error.map(media_error),
            Transport::Torrent(stream) => stream.stats().error.map(torrent_error),
            Transport::File => None,
        }
    }

    fn reconnecting(&self) -> bool {
        match &self.transport {
            Transport::Http(session) => session.stats().reconnecting,
            Transport::Torrent(stream) => {
                stream.stats().state == panorama_core::torrent::TorrentState::Reconnecting
            }
            Transport::File => false,
        }
    }

    fn is_local(&self) -> bool {
        matches!(self.transport, Transport::File)
    }

    fn played(&self) {
        match &self.transport {
            Transport::Http(session) => session.played(),
            Transport::Torrent(stream) => stream.played(),
            Transport::File => {}
        }
    }

    fn torrent(&self) -> Option<TorrentStats> {
        match &self.transport {
            Transport::Torrent(stream) => Some(stream.stats()),
            _ => None,
        }
    }

    fn can_compare_subtitles(&self) -> bool {
        match &self.transport {
            // The proxy can only read ahead in a file whose size it knows.
            Transport::Http(session) => session.stats().size_bytes.is_some(),
            Transport::File | Transport::Torrent(_) => true,
        }
    }

    fn timings(&mut self) -> Vec<(i64, Option<Timing>)> {
        self.timings.news()
    }

    fn stop(&mut self) {
        self.close_started = Some(tokio::time::Instant::now());
        if let Some(player) = &self.player {
            let _ = player.stop();
        }
    }

    fn close_session(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            match &self.transport {
                Transport::Http(session) => session.close().await,
                Transport::Torrent(stream) => {
                    let _ = stream.close().await;
                }
                Transport::File => {}
            }
            self.cancel.cancel();
        })
    }

    fn close_player(mut self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let started = self.close_started.unwrap_or_else(tokio::time::Instant::now);
            if let Some(player) = self.player.take() {
                let done = player.close();
                wait_for_close(done, self.events.take(), self.shutdown).await;
            }
            if self.diagnostics {
                crate::debug::log(format!("player close_ms={}", started.elapsed().as_millis()));
            }
        })
    }
}

/// Bytes a second a torrent may take while plenty is buffered: half as much again as playing
/// uses, so the rest of the connection stays free and the buffer still grows. `None`, full
/// speed, whenever that is not certain.
fn torrent_limit(
    cache: &CacheState,
    size: u64,
    duration: Option<f64>,
    limited: bool,
) -> Option<u32> {
    let duration = duration.filter(|seconds| *seconds > 0.0)?;
    let speed = cache.playback_speed.max(0.25);
    let enough = if limited { 20.0 } else { 30.0 };
    let healthy = !cache.buffering
        && cache
            .buffered_seconds
            .is_some_and(|seconds| seconds / speed >= enough);
    // librqbit acquires a whole 16 KiB request at once. A smaller per-second
    // quota would reject the request instead of waiting for it.
    let rate = size as f64 / duration * speed * 1.5;
    (healthy && rate.is_finite() && rate > 0.0).then_some((rate as u32).max(16 * 1024))
}

/// How much mpv may hold ahead of and behind the picture. A film the proxy keeps on disk needs
/// only enough in memory to ride out a slow disk; the rest would be a second copy. Never less
/// than 64 MiB: a paused party member is ready with three seconds, which the heaviest scenes
/// fill 48 MiB with.
fn buffer_limits(full: u64, on_disk: bool) -> (u64, u64) {
    const MIB: u64 = 1 << 20;
    if on_disk {
        ((full / 2).max(64 * MIB), 16 * MIB)
    } else {
        (full, 32 * MIB)
    }
}

/// How much playing needs the network: all of it while little is buffered, `held` seconds in
/// the proxy included, unless that little is the end of the film.
fn network_need(cache: &CacheState, held: f64, duration: Option<f64>) -> Need {
    let ending = duration
        .zip(cache.cache_end_seconds)
        .is_some_and(|(duration, end)| end >= duration - 1.0);
    let enough = cache
        .buffered_seconds
        .is_some_and(|seconds| (seconds + held) / cache.playback_speed.max(0.25) >= LOW_BUFFER);
    if !cache.buffering && (ending || enough) {
        Need::Healthy
    } else {
        Need::Urgent
    }
}

/// The most mpv may read ahead into. A file on this computer's disk is always at hand, so more
/// than a little of it would only be a second copy in memory.
pub(super) fn video_buffer(transport: &Transport, full: u64) -> u64 {
    match transport {
        Transport::File => full.min(64 << 20),
        Transport::Http(_) | Transport::Torrent(_) => full,
    }
}

/// How mpv reads what plays: the loopback proxy waits out an outage with the read held open, and
/// a local file needs no more than a few seconds ahead.
fn read_options(transport: &Transport) -> &'static [(&'static str, &'static str)] {
    match transport {
        // Both wait out an outage behind an open read.
        Transport::Http(_) | Transport::Torrent(_) => panorama_mpv::LOOPBACK_HTTP_OPTIONS,
        Transport::File => &[("cache-secs", "15")],
    }
}

/// The renderer, its cost and the memory it may read ahead into.
fn draw_options(setup: Setup, detail: Detail, video_buffer: u64) -> Vec<(String, String)> {
    let options: &[(&str, &str)] = match detail {
        Detail::Fast => panorama_mpv::FAST_RENDER_OPTIONS,
        Detail::Integrated => panorama_mpv::INTEGRATED_RENDER_OPTIONS,
        Detail::Fine | Detail::Sharp => panorama_mpv::FINE_RENDER_OPTIONS,
        Detail::Standard | Detail::Measured => &[],
    };
    // Measuring every HDR frame's brightness is a compute pass that most films' own metadata
    // makes unnecessary, and one a fanless Mac feels.
    let peak = match detail {
        Detail::Fast | Detail::Integrated => None,
        Detail::Standard => Some(("hdr-compute-peak", "no")),
        Detail::Measured | Detail::Fine | Detail::Sharp => Some(("hdr-compute-peak", "auto")),
    };
    [
        ("vo".to_owned(), setup.renderer.mpv().to_owned()),
        ("demuxer-max-bytes".to_owned(), video_buffer.to_string()),
    ]
    .into_iter()
    .chain(
        (options.iter().copied())
            .chain(peak)
            .chain((detail == Detail::Sharp).then_some(panorama_mpv::SHARP_SCALE))
            .map(|(name, value)| (name.into(), value.into())),
    )
    .collect()
}

/// Windows can hand a flip-model picture straight to the screen as an overlay, which some AMD and
/// NVIDIA drivers show black or flickering. Without the flip model it never does. mpv has the
/// option only on Windows.
fn flip_option(compatible: bool, windows: bool) -> Option<(String, String)> {
    (compatible && windows).then(|| ("d3d11-flip".into(), "no".into()))
}

/// Init options, including the bundled faces libass loads before any subtitle renders and
/// the shader cache, which libmpv leaves off without a folder of its own: a weak GPU
/// otherwise compiles every shader again before each first frame.
fn init_options(
    fonts: Option<&std::path::Path>,
    shaders: Option<&std::path::Path>,
    hardware: bool,
) -> Vec<(String, String)> {
    fonts
        .and_then(std::path::Path::to_str)
        .map(|dir| {
            vec![
                ("sub-fonts-dir".into(), dir.into()),
                ("sub-font".into(), "Aspekta 400".into()),
            ]
        })
        .unwrap_or_default()
        .into_iter()
        .chain(
            shaders
                .and_then(std::path::Path::to_str)
                .map(|dir| ("gpu-shader-cache-dir".into(), dir.into())),
        )
        .chain([("sid".into(), "no".into())])
        .chain((!hardware).then(|| ("hwdec".into(), "no".into())))
        .collect()
}

async fn wait_for_close(
    done: mpsc::Receiver<Result<(), panorama_mpv::MpvError>>,
    events: Option<mpsc::Receiver<PlayerEvent>>,
    shutdown: bool,
) {
    loop {
        let completed = done.try_recv();
        if completed == Ok(Err(panorama_mpv::MpvError::ShutdownTimeout)) {
            // mpv lives on, with its cache and surface, until its teardown thread finishes.
            crate::debug::log("player teardown exceeded its deadline; mpv still closing".into());
        }
        if shutdown
            || events.as_ref().is_none_or(|events| {
                events
                    .try_iter()
                    .any(|event| event == PlayerEvent::Shutdown)
            })
            || !matches!(completed, Err(mpsc::TryRecvError::Empty))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_torrent_is_limited_only_while_plenty_is_buffered() {
        // Eight megabits a second.
        let size = 100_000_000;
        let at = |buffered, buffering, speed| CacheState {
            buffered_seconds: buffered,
            buffering,
            playback_speed: speed,
            ..Default::default()
        };
        let limit = |cache: &CacheState, limited| torrent_limit(cache, size, Some(100.0), limited);
        assert_eq!(limit(&at(Some(29.0), false, 1.0), false), None);
        assert_eq!(limit(&at(Some(30.0), false, 1.0), false), Some(1_500_000));
        assert_eq!(limit(&at(Some(21.0), false, 1.0), true), Some(1_500_000));
        assert_eq!(limit(&at(Some(19.0), false, 1.0), true), None);
        assert_eq!(limit(&at(Some(40.0), false, 2.0), false), None);
        assert_eq!(limit(&at(Some(60.0), false, 2.0), false), Some(3_000_000));
        assert_eq!(limit(&at(Some(60.0), true, 1.0), true), None);
        assert_eq!(limit(&at(None, false, 1.0), true), None);
        let full = at(Some(60.0), false, 1.0);
        assert_eq!(torrent_limit(&full, size, None, true), None);
        assert_eq!(torrent_limit(&full, size, Some(0.0), true), None);
        assert_eq!(
            torrent_limit(&full, 1024, Some(60.0), true),
            Some(16 * 1024)
        );
        assert_eq!(torrent_limit(&full, 0, Some(60.0), true), None);
    }

    #[test]
    fn playback_needs_the_network_to_itself_only_while_the_buffer_is_low() {
        let cache = |buffered, end, buffering, speed| CacheState {
            buffered_seconds: buffered,
            cache_end_seconds: end,
            buffering,
            playback_speed: speed,
            ..Default::default()
        };
        for (state, need) in [
            (cache(None, None, false, 1.0), Need::Urgent),
            (cache(Some(5.0), Some(65.0), false, 1.0), Need::Urgent),
            (cache(Some(10.0), Some(70.0), false, 1.0), Need::Healthy),
            (cache(Some(10.0), Some(70.0), false, 2.0), Need::Urgent),
            (cache(Some(30.0), Some(90.0), true, 1.0), Need::Urgent),
            (cache(Some(2.0), Some(99.5), false, 1.0), Need::Healthy),
        ] {
            assert_eq!(network_need(&state, 0.0, Some(100.0)), need, "{state:?}");
        }
        // Little in the player but plenty behind it, in the proxy.
        let low = cache(Some(2.0), Some(62.0), false, 1.0);
        assert_eq!(network_need(&low, 60.0, Some(100.0)), Need::Healthy);
    }

    #[test]
    fn a_film_kept_on_disk_takes_less_memory() {
        let mib = |(ahead, behind): (u64, u64)| (ahead >> 20, behind >> 20);
        for (full, on_disk, limits) in [
            (64, true, (64, 16)),
            (128, true, (64, 16)),
            (256, true, (128, 16)),
            (256, false, (256, 32)),
        ] {
            assert_eq!(mib(buffer_limits(full << 20, on_disk)), limits);
        }
    }

    /// A 20 Mbps film when the link falls from 100 Mbps to 10, one simulated second at a time.
    #[test]
    fn a_link_that_falls_behind_claims_the_network_then_suggests_a_lighter_source() {
        use crate::playback::health::Health;
        let (source, mut buffer, mut buffering) = (20.0, 0.0_f64, false);
        let (mut health, mut stalls) = (Health::default(), 0);
        let (mut claimed, mut emptied, mut suggested) = (None, None, None);
        for second in 0..180 {
            let rate = if second < 10 { 100.0 } else { 10.0 };
            buffer = (buffer + rate / source - if buffering { 0.0 } else { 1.0 }).min(30.0);
            if buffer <= 0.0 && !buffering {
                (buffering, buffer) = (true, 0.0);
                stalls += 1;
                emptied.get_or_insert(second);
            } else if buffering && buffer >= 5.0 {
                buffering = false;
            }
            let cache = CacheState {
                buffered_seconds: Some(buffer),
                buffering,
                playback_speed: 1.0,
                ..Default::default()
            };
            if second >= 10 && network_need(&cache, 0.0, Some(7200.0)) == Need::Urgent {
                claimed.get_or_insert(second);
            }
            let link = LinkHealth {
                source_mbps: Some(source),
                download_mbps: Some(rate),
                transfer_demanded: Some(buffer < 30.0),
                held_seconds: 0.0,
                wait_for: None,
            };
            health.observe(link, buffering, Some(buffer), stalls);
            if second < 10 {
                assert!(!health.too_heavy);
            } else if health.too_heavy {
                suggested.get_or_insert(second);
            }
        }
        // Other downloads give way before the film stops, not after.
        assert!(
            claimed.unwrap() < emptied.unwrap(),
            "{claimed:?} {emptied:?}"
        );
        assert!(suggested.unwrap() > emptied.unwrap(), "{suggested:?}");
        assert!(suggested.unwrap() < 120, "{suggested:?}");
    }

    #[tokio::test]
    async fn close_timeout_and_disconnect_release_the_host() {
        for completion in [Some(Err(panorama_mpv::MpvError::ShutdownTimeout)), None] {
            let (sender, done) = mpsc::channel();
            let (_events_sender, events) = mpsc::channel();
            if let Some(result) = completion {
                sender.send(result).unwrap();
            }
            drop(sender);
            assert!(
                tokio::time::timeout(
                    Duration::from_millis(100),
                    wait_for_close(done, Some(events), false),
                )
                .await
                .is_ok()
            );
        }
    }

    #[test]
    fn init_options_are_all_accepted_by_the_mpv_host() {
        let names: Vec<_> = init_options(
            Some(std::path::Path::new("/fonts")),
            Some(std::path::Path::new("/shaders")),
            true,
        )
        .into_iter()
        .map(|(name, _)| name)
        .collect();
        assert_eq!(
            names,
            ["sub-fonts-dir", "sub-font", "gpu-shader-cache-dir", "sid"]
        );
        for name in &names {
            assert!(
                panorama_mpv::EXTRA_OPTIONS.contains(&name.as_str()),
                "{name}"
            );
        }
    }

    #[test]
    fn the_loopback_proxy_is_read_without_a_network_timeout() {
        assert_eq!(
            panorama_mpv::LOOPBACK_HTTP_OPTIONS,
            [("network-timeout", "0")]
        );
        for (name, value) in panorama_mpv::LOOPBACK_HTTP_OPTIONS {
            assert!(panorama_mpv::EXTRA_OPTIONS.contains(name), "{name}");
            assert!(!value.contains('\0'));
        }
    }

    #[test]
    fn a_local_file_reads_little_ahead() {
        assert_eq!(read_options(&Transport::File), [("cache-secs", "15")]);
        assert!(panorama_mpv::EXTRA_OPTIONS.contains(&"cache-secs"));
        for full in [64, 128, 256] {
            assert_eq!(video_buffer(&Transport::File, full << 20), 64 << 20);
        }
    }

    #[test]
    fn disabling_hardware_decoding_overrides_the_platform_default() {
        assert!(panorama_mpv::EXTRA_OPTIONS.contains(&"hwdec"));
        assert!(init_options(None, None, false).contains(&("hwdec".into(), "no".into())));
        assert!(
            !init_options(None, None, true)
                .iter()
                .any(|(name, _)| name == "hwdec")
        );
    }

    #[test]
    fn compatible_video_output_turns_the_flip_model_off_on_windows_only() {
        let (name, value) = flip_option(true, true).unwrap();
        assert_eq!((name.as_str(), value.as_str()), ("d3d11-flip", "no"));
        assert!(panorama_mpv::EXTRA_OPTIONS.contains(&name.as_str()));
        for (compatible, windows) in [(false, true), (true, false), (false, false)] {
            assert_eq!(flip_option(compatible, windows), None);
        }
    }

    #[test]
    fn each_level_of_detail_asks_mpv_for_its_own_scaling() {
        let setup = Setup {
            renderer: crate::performance::Renderer::GpuNext,
            hardware: true,
        };
        let value = |detail, wanted: &str| {
            let options = draw_options(setup, detail, 64 << 20);
            assert!(options.contains(&("vo".into(), "gpu-next".into())));
            assert!(options.contains(&("demuxer-max-bytes".into(), "67108864".into())));
            for (name, _) in &options {
                assert!(
                    panorama_mpv::EXTRA_OPTIONS.contains(&name.as_str()),
                    "{name}"
                );
                assert!(!name.starts_with("dither") && name != "hwdec", "{name}");
            }
            (options.into_iter()).find_map(|(name, value)| (name == wanted).then_some(value))
        };
        for (detail, scale, peak, deband) in [
            (Detail::Fast, Some("bilinear"), "no", None),
            (Detail::Integrated, Some("spline36"), "no", None),
            (Detail::Standard, None, "no", None),
            (Detail::Measured, None, "auto", None),
            (Detail::Fine, None, "auto", Some("yes")),
            (Detail::Sharp, Some("ewa_lanczossharp"), "auto", Some("yes")),
        ] {
            assert_eq!(value(detail, "scale").as_deref(), scale, "{detail:?}");
            assert_eq!(
                value(detail, "hdr-compute-peak").as_deref(),
                Some(peak),
                "{detail:?}"
            );
            assert_eq!(value(detail, "deband").as_deref(), deband, "{detail:?}");
        }
    }

    #[test]
    fn runtime_properties_are_all_accepted_by_the_mpv_host() {
        let settings = crate::playback::output::PlaybackSettings::default();
        let output = crate::playback::output::properties(&settings, true, Default::default());
        let names: Vec<_> = output.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                "audio-spdif",
                "audio-device",
                "audio-channels",
                "audio-spdif",
                "target-colorspace-hint",
                "target-prim",
                "target-trc",
                "target-colorspace-hint-mode",
                "deinterlace",
                "icc-profile-auto",
                "video-sync"
            ]
        );
        for name in names
            .into_iter()
            .chain(["mute", "sub-visibility", "cache-pause-wait"])
        {
            assert!(panorama_mpv::PROPERTIES.contains(&name), "{name}");
        }
    }
}
