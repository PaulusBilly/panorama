use super::*;
use crate::playback::{source_prefs::SourcePrefs, traits::Traits};

/// Automatic source changes allowed in one play before its failure is shown.
pub(super) const MAX_FALLBACKS: u8 = 3;
/// How long a source may go without a first frame before the player says it is slow, and a
/// torrent before the next source is tried.
pub(super) const STUCK_AFTER: Duration = Duration::from_secs(45);
/// The same for a web link, whose host may stall twice before its answer comes. One that fails
/// outright moves on at once.
pub(super) const HTTP_STUCK_AFTER: Duration = Duration::from_secs(70);

/// Reopenings allowed within `REOPENS_KEPT` when a stream ends before its film does.
pub(super) const MAX_REOPENS: usize = 2;
const REOPENS_KEPT: Duration = Duration::from_secs(300);
/// Reopenings allowed within `REOPENS_KEPT` when the graphics driver restarts.
const MAX_GPU_LOSSES: usize = 3;
/// An end this near where the last reopening went on from, in seconds, is the same end.
const SAME_END: f64 = 5.0;

/// How often a play's memory use is read for the report.
const MEMORY_EVERY: Duration = Duration::from_secs(10);

/// The furthest one position report may move past the last one without a seek.
pub(super) const MAX_LEAP: f64 = 30.0;

impl Runner {
    pub(super) async fn player_command(&mut self, command: Command) {
        if matches!(command, Command::Seek(value) | Command::SeekRelative(value) | Command::SetSpeed(value) if !value.is_finite())
        {
            return;
        }
        let command = match command {
            Command::TogglePause => Command::SetPaused(!self.model.paused),
            Command::SeekRelative(delta) => Command::Seek((self.position + delta).max(0.0)),
            Command::Seek(seconds) => Command::Seek(seconds.max(0.0)),
            Command::SetVolume(volume) => Command::SetVolume(volume.min(100)),
            Command::SetSpeed(speed) => Command::SetSpeed(speed.clamp(0.9, 1.1)),
            command => command,
        };
        // The player lost its picture after the end: open a new one where this one is wanted.
        if self.device_lost && matches!(command, Command::Seek(_) | Command::SetPaused(false)) {
            self.device_lost = false;
            if let Command::Seek(seconds) = command {
                self.position = seconds;
            } else {
                self.pause_wanted = false;
                self.emit(HostEvent::Mpv(PlayerEvent::Pause(false)));
            }
            if let Some(selection) = &mut self.selection {
                selection.start = if self.position > 0.0 {
                    StartMode::Resume(self.position)
                } else {
                    StartMode::Restart
                };
            }
            self.trouble = Some(Trouble::DeviceLost);
            return;
        }
        if let Some(active) = &mut self.active {
            if let Err(error) = active.command(&command) {
                self.emit(HostEvent::Failed(error));
                return;
            }
            if matches!(command, Command::Seek(_)) {
                self.resume = None;
                self.awaiting_resume = None;
            }
        } else if let Command::Seek(seconds) = command {
            self.resume = Some(seconds);
            self.awaiting_resume = Some(seconds);
            if let Some(selection) = &mut self.selection {
                selection.start = StartMode::Resume(seconds);
            }
        }
        match command {
            Command::SetPaused(paused) => {
                self.pause_wanted = paused;
                self.emit(HostEvent::Mpv(PlayerEvent::Pause(paused)));
                self.sample(false).await;
            }
            Command::SetVolume(volume) => self.emit(HostEvent::Volume(volume)),
            Command::SetMuted(muted) => self.emit(HostEvent::Muted(muted)),
            Command::Seek(seconds) => {
                if !self.model.seeking() {
                    self.left_at = self.position;
                }
                self.position = seconds;
                self.emit(HostEvent::Seeked(seconds));
                self.sample(true).await;
            }
            _ => {}
        }
        self.presence();
    }

    /// Tell the player what file plays, read through the local proxy when the addon didn't
    /// say: subtitle addons answer with files made for it.
    fn describe_file(&self) {
        // Always told, even knowing nothing: the player's subtitles wait for this.
        let hints = self
            .selection
            .as_ref()
            .and_then(PlaybackSelection::selected)
            .map(crate::playback::file_info::hints)
            .unwrap_or_default();
        let url = self
            .active
            .as_ref()
            .and_then(|active| active.local_stream())
            .map(str::to_owned);
        let events = self.events.clone();
        tokio::spawn(async move {
            let file = match url {
                Some(url) => crate::playback::file_info::read(&url, hints).await,
                None => hints,
            };
            let _ = events.unbounded_send(HostEvent::File(file));
        });
    }

    pub(super) async fn sample(&mut self, seek: bool) {
        let Some(selection) = &self.selection else {
            return;
        };
        if !self.begun || self.awaiting_resume.is_some() {
            return;
        }
        let sample = PlaybackSample {
            // Until a seek lands the player may still read as where it was: the seek's target
            // is where it is going.
            time_secs: self.model.seek_target().or(self.model.time).unwrap_or(0.0),
            duration_secs: self.model.duration.unwrap_or(0.0),
            paused: self.model.paused,
        };
        self.progress
            .send(if seek {
                Progress::Seek(selection.film.id.clone(), sample)
            } else {
                Progress::Sample(selection.film.id.clone(), sample)
            })
            .await;
    }

    pub(super) async fn tick(&mut self) {
        let events = self
            .active
            .as_mut()
            .map(|active| active.events())
            .unwrap_or_default();
        let timings = self.active.as_mut().map(|active| active.timings());
        for (id, timing) in timings.unwrap_or_default() {
            self.emit(HostEvent::Timing(id, timing));
        }
        // The size it takes may only be known once the source has answered.
        if !self.model.can_compare_subtitles
            && let Some(active) = &self.active
            && active.can_compare_subtitles()
        {
            self.emit(HostEvent::SubtitlesComparable);
        }
        for event in events {
            if let PlayerEvent::FrameRate(rate) = &event {
                self.frame_rate = *rate;
            }
            // With nothing playing there is nothing to bring back; Retry opens a new player.
            if event == PlayerEvent::DeviceLost {
                match self.model.status {
                    // Replaced on the next seek or unpause.
                    Status::Ended => {
                        self.device_lost = true;
                        continue;
                    }
                    Status::Error(_) | Status::NoPeers => continue,
                    _ => {}
                }
            }
            let drawn = self.watch.drawn();
            if let Some(trouble) = self.watch.observe(&event, Instant::now()) {
                // What follows, such as the player shutting down, is this failure's doing.
                self.trouble = Some(trouble);
                break;
            }
            // What failed after drawing, or around a driver restart, isn't held against it later.
            if !drawn && self.watch.drawn() && !self.recovery.drew && self.gpu_losses.is_empty() {
                if let (Some(_), Some(setup)) = (self.recovery.renderer, self.setup) {
                    self.backend.renderer_failed(setup.renderer.other());
                }
                if self.recovery.software && self.recovery.hung {
                    self.backend.decoder_hung();
                }
            }
            // Once playing, the position only creeps forward, and a seek sets it itself: a
            // leap is mpv calling a stream that died its end, and goes nowhere.
            if let PlayerEvent::TimePos(Some(seconds)) = &event
                && self.model.advancing()
                && *seconds > self.position + MAX_LEAP
            {
                continue;
            }
            // A stream that breaks off looks like its end to mpv.
            if matches!(
                event,
                PlayerEvent::EofReached(true)
                    | PlayerEvent::EndFile {
                        reason: panorama_mpv::EndReason::Eof,
                        ..
                    }
            ) && self.breaks_off()
            {
                self.ended_early = true;
                break;
            }
            // The proxy can identify a provider error that mpv sees only as a failed read.
            if matches!(
                event,
                PlayerEvent::Error(_)
                    | PlayerEvent::EndFile {
                        reason: panorama_mpv::EndReason::Error(_),
                        ..
                    }
            ) && let Some(
                error @ (PlaybackError::RateLimited
                | PlaybackError::VideoServerUnavailable
                | PlaybackError::SourceExpired
                | PlaybackError::SourceNotReady
                | PlaybackError::Account
                | PlaybackError::SourceUnavailable),
            ) = self.active.as_ref().and_then(|active| active.error())
            {
                self.emit(HostEvent::Failed(error));
                continue;
            }
            // mpv failing to open the source before any frame is the source's failure, the
            // same as the host failing to reach it: another source may play.
            if let PlayerEvent::Error(error)
            | PlayerEvent::EndFile {
                reason: panorama_mpv::EndReason::Error(error),
                ..
            } = &event
                && self.model.status != Status::NoPeers
                && self.can_fall_back(PlaybackError::from(*error))
            {
                self.fallback_due = Some(PlaybackError::from(*error));
                continue;
            }
            // A refused seek leaves playback where it was.
            if matches!(event, PlayerEvent::SeekRefused) && self.model.seeking() {
                self.position = self.left_at;
            }
            // Until a seek lands, mpv may still report where it was: the seek's target holds.
            let settled = !self.model.seeking();
            if let PlayerEvent::TimePos(Some(seconds)) = &event
                && settled
                && seconds.is_finite()
                && *seconds >= 0.0
                && self.resume.is_none()
                && self
                    .awaiting_resume
                    .is_none_or(|target| (*seconds - target).abs() <= 3.0)
            {
                self.awaiting_resume = None;
                self.position = *seconds;
            }
            let mut link = None;
            if let PlayerEvent::DemuxerCacheState(cache) = &event
                && let Some(active) = &self.active
            {
                link = active.cache(
                    cache,
                    self.origin.elapsed().as_millis() as u64,
                    self.model.duration,
                );
            }
            let time = settled && matches!(event, PlayerEvent::TimePos(Some(_)));
            let pause = matches!(event, PlayerEvent::Pause(_));
            let was_ended = self.model.status == Status::Ended;
            let shutdown = matches!(event, PlayerEvent::Shutdown);
            self.emit(HostEvent::Mpv(event));
            if let Some(link) = link
                && self
                    .last_link
                    .is_none_or(|last| last.elapsed() >= self.link_interval)
            {
                self.last_link = Some(Instant::now());
                self.emit(HostEvent::Link(link));
            }
            let ended = !was_ended && self.model.status == Status::Ended;
            if !self.begun
                && self.model.status == Status::Ready
                && let Some(selection) = &self.selection
            {
                self.progress
                    .send(Progress::Begin(
                        Box::new(selection.clone()),
                        selection.start.seconds(),
                    ))
                    .await;
                self.begun = true;
                self.reopening = false;
                if let Some(active) = &self.active {
                    active.played();
                }
                self.describe_file();
            }
            if time || pause {
                self.sample(false).await;
            }
            if ended
                && self.begun
                && let Some(selection) = &self.selection
            {
                self.progress
                    .send(Progress::Finish(selection.film.id.clone()))
                    .await;
            }
            if shutdown && self.model.surface_visible() {
                self.emit(HostEvent::Failed(
                    crate::playback::model::PlaybackError::Unknown,
                ));
            }
        }
        self.presence();
    }

    /// Whether `error` should move playback to another source instead of being shown: only
    /// before the first frame, for failures another source can avoid, within the try budget.
    pub(super) fn can_fall_back(&self, error: PlaybackError) -> bool {
        use PlaybackError::*;
        !self.begun
            && self.fallbacks < MAX_FALLBACKS
            && matches!(
                error,
                SourceUnavailable
                    | SourceExpired
                    | SourceNotReady
                    | Account
                    | VideoServerUnavailable
                    | NoPeers
                    | NoVideoFile
                    | EpisodeNotFound
                    | Network
                    | Decode
            )
            && self.next_source().is_some()
    }

    pub(super) fn next_source(&self) -> Option<SourceRef> {
        let selection = self.selection.as_ref()?;
        let film = &selection.film;
        let mut taste = crate::performance::Taste {
            seconds: crate::film_display::seconds(
                film.runtime.as_deref(),
                &film.episodes,
                &selection.video_id,
            ),
            ..self.backend.taste()
        };
        taste.legacy_renderer |=
            (self.setup).is_some_and(|setup| setup.renderer == crate::performance::Renderer::Gpu);
        // Another addon's copy of the file that failed may well play.
        taste.sources.dedupe = false;
        // A party friend's only choices are copies of the host's file, whatever they prefer,
        // but never a torrent they asked to avoid.
        if self.party.is_some() {
            taste.sources = SourcePrefs {
                hide_torrents: taste.sources.hide_torrents,
                ..Default::default()
            };
        }
        crate::playback::selection::recommended(&selection.groups, &taste)
            .into_iter()
            .filter(|source| {
                self.party.as_ref().is_none_or(|host| {
                    crate::party::copies::is_hosts_file(host, &selection.groups, *source)
                })
            })
            .find(|source| !self.tried.contains(source))
    }

    /// Start the next ranked source in place of a failed one, or show the failure when none
    /// is left. The play keeps its resume point.
    pub(super) async fn fall_back(&mut self) {
        let Some(error) = self.fallback_due.take() else {
            return;
        };
        let (Some(mut selection), Some(source)) = (self.selection.clone(), self.next_source())
        else {
            self.emit(HostEvent::Failed(error));
            return;
        };
        crate::debug::log(format!("player fallback after={error:?}"));
        self.record.failed(error);
        self.fallbacks += 1;
        selection.source = source;
        self.start_instead(selection).await;
    }

    /// Start `selection` in place of the source playing, paused if the viewer had paused.
    async fn start_instead(&mut self, selection: PlaybackSelection) {
        let paused = self.pause_wanted;
        self.forget_interruption();
        self.start(selection, self.window.clone(), true).await;
        self.emit(HostEvent::FallingBack);
        if paused {
            self.pause_wanted = true;
            self.emit(HostEvent::Mpv(PlayerEvent::Pause(true)));
        }
    }

    /// Carry the film on from the next ranked source, where it is, because this one's link died.
    /// Should that fail to start, the usual fallback takes over with a full budget.
    pub(super) async fn move_on(&mut self) {
        self.link_dead = false;
        let (Some(mut selection), Some(source)) = (self.selection.clone(), self.next_source())
        else {
            return;
        };
        crate::debug::log("player link dead".into());
        if let Some(active) = &self.active {
            active.moving_on();
        }
        self.record.failed(PlaybackError::SourceExpired);
        selection.source = source;
        selection.start = StartMode::Resume(self.position);
        self.fallbacks = 0;
        self.start_instead(selection).await;
    }

    /// Open the same source where it was with another renderer or decoder, or the same ones after
    /// the graphics driver restarted. When neither is left to try, stop and say so rather than
    /// play sound over a black window.
    pub(super) async fn recover(&mut self, trouble: Trouble) {
        let mut next = self
            .setup
            .and_then(|setup| self.recovery.after(trouble, setup));
        if let Some(next) = &mut next {
            next.drew |= self.watch.drawn();
        }
        if trouble == Trouble::DeviceLost {
            self.gpu_losses.retain(|at| at.elapsed() < REOPENS_KEPT);
            if self.gpu_losses.len() >= MAX_GPU_LOSSES {
                next = None;
            }
            self.gpu_losses.push(Instant::now());
        }
        crate::debug::log(format!("player trouble={trouble:?} next={next:?}"));
        let Some(mut selection) = self.selection.clone() else {
            return;
        };
        if self.position > 0.0 {
            selection.start = StartMode::Resume(self.position);
        }
        let Some(next) = next else {
            // Slowness is not proof of failure: keep waiting, as for any slow source.
            let error = match trouble {
                Trouble::Stuck => return,
                Trouble::Renderer | Trouble::DeviceLost => PlaybackError::VideoOutput,
                Trouble::Decoder => PlaybackError::Decode,
            };
            self.selection = Some(selection);
            self.record.exhausted(error);
            self.stop().await;
            self.emit(HostEvent::Failed(error));
            return;
        };
        let paused = self.model.paused;
        let reopening = self.reopening;
        self.record.redrawn(trouble);
        self.start(selection, self.window.clone(), true).await;
        self.reopening = reopening;
        self.recovery = next;
        if paused {
            self.emit(HostEvent::Mpv(PlayerEvent::Pause(true)));
        }
    }

    /// Whether an end reported now is a stream breaking off rather than the film's own: over 30
    /// seconds, and over a twentieth of it, are still to come. A file on this computer never
    /// breaks off, and neither does a stream that ends where it did before without an error:
    /// its stated length is wrong.
    fn breaks_off(&self) -> bool {
        let Some(active) = self.active.as_ref().filter(|active| !active.is_local()) else {
            return false;
        };
        let midway = |duration: f64| {
            duration > 60.0 && duration - self.position > 30.0 && self.position / duration < 0.95
        };
        if self.reopening {
            // It was midway when it broke off, whether or not it has said its length again.
            return matches!(
                self.model.status,
                Status::Preparing(_) | Status::Ready | Status::Buffering
            ) && self.model.duration.is_none_or(midway);
        }
        // Until playback is back where it was, an end says nothing about that spot.
        let same_end = self.awaiting_resume.is_none()
            && self
                .last_reopen_position
                .is_some_and(|last| (self.position - last).abs() <= SAME_END)
            && active.error().is_none();
        self.begun
            && matches!(self.model.status, Status::Ready | Status::Buffering)
            && self.model.duration.is_some_and(midway)
            && !same_end
    }

    /// Open the same source again where its stream broke off, without a word. One that keeps
    /// breaking off fails instead, at the same spot, so a retry goes on from there.
    pub(super) async fn reopen(&mut self) {
        self.ended_early = false;
        self.reopened.retain(|at| at.elapsed() < REOPENS_KEPT);
        let Some(mut selection) = self.selection.clone() else {
            return;
        };
        crate::debug::log(format!("player stream broke off n={}", self.reopened.len()));
        if self.reopened.len() >= MAX_REOPENS {
            // Said while the player is still open: once it shows again, this is no reason to
            // change the source.
            let error = self.active.as_ref().and_then(|active| active.error());
            self.emit(HostEvent::Failed(error.unwrap_or(PlaybackError::Network)));
            return;
        }
        self.reopened.push(Instant::now());
        self.last_reopen_position = Some(self.position);
        selection.start = StartMode::Resume(self.position);
        let recovery = self.recovery;
        self.start(selection, self.window.clone(), true).await;
        self.reopening = true;
        self.recovery = recovery;
        if self.pause_wanted {
            self.emit(HostEvent::Mpv(PlayerEvent::Pause(true)));
        }
    }

    /// Once a second: frames this computer dropped. The player carries on as it is; the next
    /// one and the next recommendation take it into account.
    fn watch_frames(&mut self) {
        let steady = self.model.status == Status::Ready
            && self.model.advancing()
            && !self.model.paused
            && !self.model.seeking()
            && !self.background;
        let Some(stage) = self.smoothness.observe(
            Instant::now().into_std(),
            self.model.dropped,
            self.frame_rate,
            steady,
        ) else {
            return;
        };
        if let Some(source) = self
            .selection
            .as_ref()
            .and_then(PlaybackSelection::selected)
        {
            self.backend.strained(stage, Traits::of(source));
        }
    }

    fn read_memory(&mut self) {
        if self.active.is_none()
            || (self.memory_read).is_some_and(|last| last.elapsed() < MEMORY_EVERY)
        {
            return;
        }
        self.memory_read = Some(Instant::now());
        let record = self.record.clone();
        tokio::task::spawn_blocking(move || record.memory(crate::settings_metrics::memory()));
    }

    /// Once a second: a transport failure, or else the torrent's health. The engine reports
    /// `Stalled` and `NoPeers` only together with an error, so an error replaces the reading.
    pub(super) fn poll_stats(&mut self) {
        self.watch_frames();
        self.read_memory();
        if self.active.is_some()
            && !matches!(self.model.status, Status::Error(_) | Status::NoPeers)
            && let Some(trouble) = self.watch.check(Instant::now())
        {
            // With nothing left to change, a stuck player only waits.
            if trouble != Trouble::Stuck
                || self
                    .setup
                    .is_some_and(|setup| self.recovery.after(trouble, setup).is_some())
            {
                self.trouble = Some(trouble);
                return;
            }
            if !self.can_fall_back(PlaybackError::SourceUnavailable) {
                self.record.stuck();
            }
        }
        if self.model.status == Status::NoPeers {
            return;
        }
        let patience = if self.torrent_since.is_some() {
            STUCK_AFTER
        } else {
            HTTP_STUCK_AFTER
        };
        // Still no first frame long after starting: treat the source as unplayable, but only
        // when there is somewhere to go; otherwise keep waiting as before.
        if !self.begun
            && self.fallback_due.is_none()
            && self
                .source_since
                .is_some_and(|since| since.elapsed() >= patience)
            && matches!(self.model.status, Status::Preparing(_) | Status::Buffering)
            && self.can_fall_back(PlaybackError::SourceUnavailable)
        {
            self.fallback_due = Some(PlaybackError::SourceUnavailable);
            return;
        }
        // Nowhere else to go: keep waiting, but say so rather than spin without end.
        if !self.begun
            && !self.model.slow
            && self.fallback_due.is_none()
            && !self.can_fall_back(PlaybackError::SourceUnavailable)
            && self
                .source_since
                .is_some_and(|since| since.elapsed() >= STUCK_AFTER)
            && matches!(self.model.status, Status::Preparing(_) | Status::Buffering)
        {
            self.emit(HostEvent::Slow);
        }
        let Some(active) = self.active.as_ref() else {
            return;
        };
        let reconnecting = active.reconnecting()
            && !matches!(self.model.status, Status::Error(_) | Status::NoPeers);
        let (error, stats) = (active.error(), active.torrent());
        let link_dead = active.link_dead();
        if reconnecting != self.model.reconnecting {
            self.emit(HostEvent::Reconnecting(reconnecting));
        }
        if let Some(error) = error {
            if error == PlaybackError::NoPeers || !matches!(self.model.status, Status::Error(_)) {
                self.emit(HostEvent::Failed(error));
            }
            if error == PlaybackError::NoPeers {
                // mpv may still be playing from its buffer; keep sound off under the overlay.
                if let Some(active) = &mut self.active {
                    let _ = active.command(&Command::SetPaused(true));
                }
                self.emit(HostEvent::Mpv(PlayerEvent::Pause(true)));
            }
            return;
        }
        // In a party everyone stays on the same file, so there the viewers choose.
        if self.begun
            && !self.in_party
            && self.party.is_none()
            && matches!(self.model.status, Status::Ready | Status::Buffering)
            && link_dead
            && self.next_source().is_some()
        {
            self.link_dead = true;
            return;
        }
        if let Some(stats) = stats
            && !matches!(self.model.status, Status::Error(_))
        {
            let since = self
                .torrent_since
                .map_or(0, |since| since.elapsed().as_millis());
            self.emit(HostEvent::Torrent(TorrentHealth {
                state: stats.state,
                peers_live: stats.peers_live,
                peers_connecting: stats.peers_connecting,
                download_bps: stats.download_bps,
                since_ms: since.try_into().unwrap_or(u64::MAX),
            }));
        }
    }

    pub(super) fn presence(&mut self) {
        if self
            .last_presence
            .is_none_or(|last| last.elapsed() >= Duration::from_secs(1))
            && let Some(selection) = &self.selection
        {
            self.progress.presence(selection, &self.model);
            self.last_presence = Some(Instant::now());
        }
    }
}
