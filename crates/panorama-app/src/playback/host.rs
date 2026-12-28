use super::{
    backend::{Backend, NativeBackend, Playback, close},
    fake::{FakeBackend, FixtureState},
    model::{HostEvent, PlaybackError, PlaybackModel, Status, TorrentHealth},
    picture::{Recovery, Setup, Trouble, Watch},
    progress::{CoreProgress, NoProgress, Progress, ProgressSink},
    report::{Kind, Recorder, Reports},
    selection::{PlaybackSelection, SourceRef, StartMode},
    subtitle_render::SubtitleSetup,
};
use crate::{performance::Smoothness, services::Services};
use futures::{StreamExt, channel::mpsc, future::BoxFuture, stream::FuturesUnordered};
use panorama_core::{
    media::fetch::MediaSource, party::PartyRelease, stremio::PlaybackSample,
    torrent::CancellationToken,
};
use panorama_mpv::{PlayerEvent, RawWindow};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::{sync::Notify, time::Instant};

pub enum Command {
    External(
        Box<PlaybackSelection>,
        mpsc::UnboundedSender<super::external::Status>,
    ),
    Start {
        window: RawWindow,
        selection: Box<PlaybackSelection>,
    },
    /// Open `source` for the play that is likely next. `resuming`: it starts further in.
    Preload {
        source: MediaSource,
        resuming: bool,
    },
    /// Call off a preload that has yet to begin.
    CancelPreload,
    SwitchSource(SourceRef),
    /// "Try another source": the best ranked source not yet tried in this play (a party guest
    /// only moves to the host's own file), from where playback is.
    NextSource,
    /// Replace the addon groups while Film still delivers sources.
    Groups(Arc<Vec<panorama_core::addons::StreamGroup>>),
    /// A party guest's player may move on by itself only to the host's own file; `None` lets
    /// it move to any source.
    Party(Option<PartyRelease>),
    Retry,
    /// "Keep waiting" on a torrent with no peers: close the stream and open it again, which
    /// is the engine's retry (it only clears a latched `NoPeers` once no lease is open).
    RetryTorrent,
    SetPaused(bool),
    TogglePause,
    Background(bool),
    Seek(f64),
    SeekRelative(f64),
    SetVolume(u8),
    SetMuted(bool),
    /// Playback rate, clamped to 0.9..=1.1; a new source starts at 1.0.
    SetSpeed(f64),
    SetAudioDelay(i32),
    SelectAudio(i64),
    SelectSubtitle(Option<i64>),
    /// Compare an addon's subtitle track with the film's own subtitles, and correct its timing.
    MatchTiming(i64),
    /// Put the track back to how it came, or stop looking.
    UndoTiming(i64),
    /// Subtitle preferences and which renderer draws the selected track.
    Subtitles(Box<SubtitleSetup>),
    /// Subtitle files to add to the loaded file; sent by the runner, not the UI.
    AddSubtitles(Vec<panorama_core::addons::SubtitleSource>),
    /// Report how the film's audio sounds, for a party that matches copies by it. Every later
    /// source reports too, until this is turned off.
    Listen(bool),
    /// Whether a watch party waits when this player stalls. Holds for every later source.
    InParty(bool),
    /// Audio and video output properties (`audio-device`, `audio-channels`, ...).
    Output(Vec<(&'static str, String)>),
    /// Night mode and volume boost.
    Sound(super::output::Sound),
    Stop,
    Attach(mpsc::UnboundedSender<HostEvent>),
    Shutdown(tokio::sync::oneshot::Sender<()>),
    #[cfg(test)]
    Headless(Box<PlaybackSelection>),
}

pub struct PlaybackHost {
    commands: tokio::sync::mpsc::UnboundedSender<Command>,
}

impl PlaybackHost {
    pub fn new(
        services: Arc<Services>,
        fixture: Option<FixtureState>,
        file: Option<PathBuf>,
    ) -> Self {
        let backend: Arc<dyn Backend> =
            if services.addons.is_none() && file.is_none() && fixture.is_some() {
                Arc::new(FakeBackend::new(fixture))
            } else {
                Arc::new(NativeBackend::new(
                    Arc::downgrade(&services),
                    file,
                    services.addons.is_none(),
                ))
            };
        Self::with_backend(
            &services.runtime,
            backend,
            Arc::new(CoreProgress::new(services.clone())),
            (services.reports.clone(), Kind::Film),
        )
    }

    /// Plays `file` with this install's player and settings, and nothing else: no history, no
    /// account, no presence.
    pub fn test(services: &Arc<Services>, file: PathBuf) -> Self {
        Self::with_backend(
            &services.runtime,
            Arc::new(NativeBackend::new(
                Arc::downgrade(services),
                Some(file),
                false,
            )),
            Arc::new(NoProgress),
            (services.reports.clone(), Kind::Test),
        )
    }

    pub fn with_backend(
        runtime: &tokio::runtime::Handle,
        backend: Arc<dyn Backend>,
        progress: Arc<dyn ProgressSink>,
        reports: (Reports, Kind),
    ) -> Self {
        let (commands, incoming) = tokio::sync::mpsc::unbounded_channel();
        let (events, receiver) = mpsc::unbounded();
        let mut runner = Runner::new(backend, progress, events);
        runner.reports = reports;
        runtime.spawn(runner.run(incoming));
        drop(receiver);
        Self { commands }
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn shutdown(&self) -> tokio::sync::oneshot::Receiver<()> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.send(Command::Shutdown(sender));
        receiver
    }

    pub fn events(&mut self) -> Option<mpsc::UnboundedReceiver<HostEvent>> {
        let (sender, receiver) = mpsc::unbounded();
        self.send(Command::Attach(sender));
        Some(receiver)
    }
}

impl Drop for PlaybackHost {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
    }
}

/// The player is looked at no more often than this, however many events it has.
const LOOK_GAP: Duration = Duration::from_millis(10);
/// How often it is looked at while work beside it runs that announces no end.
const BUSY_EVERY: Duration = Duration::from_millis(50);

type Opening = BoxFuture<'static, (u64, Result<Box<dyn Playback>, super::model::PlaybackError>)>;

struct Runner {
    backend: Arc<dyn Backend>,
    progress: Arc<dyn ProgressSink>,
    events: mpsc::UnboundedSender<HostEvent>,
    selection: Option<PlaybackSelection>,
    window: Option<RawWindow>,
    active: Option<Box<dyn Playback>>,
    /// Told by the player when it has events.
    wake: Arc<Notify>,
    external: Option<tokio::task::JoinHandle<()>>,
    background: bool,
    pending: FuturesUnordered<Opening>,
    cancel: Option<CancellationToken>,
    /// Calls off a preload that has yet to begin.
    preload: Option<CancellationToken>,
    generation: u64,
    model: PlaybackModel,
    resume: Option<f64>,
    awaiting_resume: Option<f64>,
    position: f64,
    /// Where playback was before the seek now pending, for when mpv refuses it.
    left_at: f64,
    begun: bool,
    last_presence: Option<Instant>,
    last_link: Option<Instant>,
    /// When the current torrent source started.
    torrent_since: Option<Instant>,
    /// When the current source started, to notice one stuck before its first frame.
    source_since: Option<Instant>,
    /// Sources this play has started, so a fallback never repeats one.
    tried: Vec<SourceRef>,
    /// Automatic moves to another source this play.
    fallbacks: u8,
    /// The party's release while a guest watches with it.
    party: Option<PartyRelease>,
    listen: bool,
    in_party: bool,
    /// A failure held back because another source can be tried; acted on by `fall_back`.
    fallback_due: Option<super::model::PlaybackError>,
    /// Whether this player has shown a picture, and what earlier players of the same source
    /// changed to get one.
    watch: Watch,
    recovery: Recovery,
    setup: Option<Setup>,
    /// The picture failed in a way another renderer or decoder may avoid; acted on by `recover`.
    trouble: Option<Trouble>,
    /// When the graphics driver restarted under this play.
    gpu_losses: Vec<Instant>,
    /// The graphics driver restarted after the end: the player is replaced once it is wanted.
    device_lost: bool,
    /// The stream ended long before the film does; acted on by `reopen`.
    ended_early: bool,
    /// The source's link is dead mid-film and another source is left; acted on by `move_on`.
    link_dead: bool,
    /// When this play was reopened after such an end.
    reopened: Vec<Instant>,
    /// It was opened again after such an end, and nothing of it has shown yet.
    reopening: bool,
    /// Where the last reopening went on from. An end met there again is the film's own.
    last_reopen_position: Option<f64>,
    /// Whether the viewer paused, which mpv also does by itself at the end of a stream.
    pause_wanted: bool,
    smoothness: Smoothness,
    frame_rate: Option<f64>,
    link_interval: Duration,
    origin: Instant,
    /// The latest subtitle and output settings, replayed onto every new player.
    subtitles: Option<SubtitleSetup>,
    output: Option<Vec<(&'static str, String)>>,
    sound: super::output::Sound,
    /// The addons' subtitle files for this film.
    addon_subtitles: Vec<panorama_core::addons::SubtitleSource>,
    reports: (Reports, Kind),
    /// What this play is doing, for the report.
    record: Recorder,
    memory_read: Option<Instant>,
}

impl Runner {
    fn new(
        backend: Arc<dyn Backend>,
        progress: Arc<dyn ProgressSink>,
        events: mpsc::UnboundedSender<HostEvent>,
    ) -> Self {
        let link_interval = backend.link_interval();
        Self {
            backend,
            progress,
            events,
            selection: None,
            window: None,
            active: None,
            wake: Arc::default(),
            external: None,
            background: false,
            pending: FuturesUnordered::new(),
            cancel: None,
            preload: None,
            generation: 0,
            model: PlaybackModel::new(String::new(), SourceRef::default()),
            resume: None,
            awaiting_resume: None,
            position: 0.0,
            left_at: 0.0,
            begun: false,
            last_presence: None,
            last_link: None,
            torrent_since: None,
            source_since: None,
            tried: Vec::new(),
            fallbacks: 0,
            party: None,
            listen: false,
            in_party: false,
            sound: Default::default(),
            fallback_due: None,
            watch: Watch::default(),
            recovery: Recovery::default(),
            setup: None,
            trouble: None,
            gpu_losses: Vec::new(),
            device_lost: false,
            ended_early: false,
            link_dead: false,
            reopened: Vec::new(),
            reopening: false,
            last_reopen_position: None,
            pause_wanted: false,
            smoothness: Smoothness::default(),
            frame_rate: None,
            link_interval,
            origin: Instant::now(),
            subtitles: None,
            output: None,
            addon_subtitles: Vec::new(),
            reports: (Reports::default(), Kind::Film),
            record: Recorder::default(),
            memory_read: None,
        }
    }

    fn emit(&mut self, event: HostEvent) {
        if let HostEvent::Failed(error) = &event {
            crate::debug::log(format!("player error={error:?}"));
            if self.can_fall_back(*error) {
                self.fallback_due = Some(*error);
                return;
            }
            self.record.exhausted(*error);
        }
        self.model.apply(event.clone());
        self.record.observe(&event, &self.model);
        let _ = self.events.unbounded_send(event);
    }

    /// One already begun stays for the play it is meant for.
    fn cancel_preload(&mut self) {
        if let Some(preload) = self.preload.take() {
            preload.cancel();
        }
    }

    async fn stop(&mut self) {
        self.cancel_preload();
        std::mem::take(&mut self.record).stopped();
        self.memory_read = None;
        self.source_since = None;
        self.watch = Watch::default();
        self.recovery = Recovery::default();
        self.trouble = None;
        self.device_lost = false;
        self.ended_early = false;
        self.link_dead = false;
        self.reopening = false;
        self.smoothness = Smoothness::default();
        self.frame_rate = None;
        self.generation = self.generation.wrapping_add(1);
        if let Some(active) = self.active.take() {
            close(active).await;
        }
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        if let Some(job) = self.external.take() {
            let _ = job.await;
        }
        if self.begun
            && let Some(selection) = &self.selection
        {
            self.progress
                .send(Progress::Stop(selection.film.id.clone()))
                .await;
        }
        self.begun = false;
        self.resume = None;
        self.awaiting_resume = None;
        self.progress.clear();
        self.last_presence = None;
        self.torrent_since = None;
    }

    fn preload(&mut self, source: MediaSource, resuming: bool) {
        let playing = (self.selection.as_ref())
            .and_then(PlaybackSelection::selected)
            .and_then(|playing| super::source::resolve(playing).ok());
        if matches!(playing, Some(super::source::ResolvedSource::Http(link)) if link == source) {
            return;
        }
        let cancel = CancellationToken::new();
        if let Some(before) = self.preload.replace(cancel.clone()) {
            before.cancel();
        }
        tokio::spawn(self.backend.clone().preload(source, resuming, cancel));
    }

    /// The viewer, or a failure, moved on: neither a pause nor a reopening from before counts.
    fn forget_interruption(&mut self) {
        self.pause_wanted = false;
        self.reopening = false;
        self.last_reopen_position = None;
    }

    async fn start(
        &mut self,
        selection: PlaybackSelection,
        window: Option<RawWindow>,
        continuing: bool,
    ) {
        self.stop().await;
        self.fallback_due = None;
        if !continuing {
            self.addon_subtitles.clone_from(&selection.subtitles);
            self.tried.clear();
            self.fallbacks = 0;
            self.reopened.clear();
            self.gpu_losses.clear();
            self.forget_interruption();
            self.model = PlaybackModel::new(selection.film.name.clone(), selection.source);
            self.emit(HostEvent::Closed);
            self.emit(HostEvent::Volume(100));
            self.emit(HostEvent::Muted(false));
        }
        self.record = self.reports.0.begin(self.reports.1, continuing);
        self.window = window;
        self.position = selection.start.seconds();
        self.resume = match selection.start {
            StartMode::Resume(seconds) => Some(seconds),
            StartMode::Restart => None,
        };
        self.awaiting_resume = self.resume;
        self.emit(HostEvent::SourceChanged(selection.source));
        self.emit(HostEvent::Resolving);
        if selection
            .selected()
            .is_some_and(super::torrent_ui::is_torrent)
        {
            self.torrent_since = Some(Instant::now());
            self.emit(HostEvent::Torrent(
                super::torrent_ui::TorrentHealth::connecting(),
            ));
        }
        self.source_since = Some(Instant::now());
        if !self.tried.contains(&selection.source) {
            self.tried.push(selection.source);
        }
        self.selection = Some(selection.clone());
        let generation = self.generation;
        let cancel = CancellationToken::new();
        self.cancel = Some(cancel.clone());
        // Called now rather than when first polled, so the backend reports to this play.
        let opening = self.backend.clone().resolve(selection, cancel);
        self.pending
            .push(Box::pin(async move { (generation, opening.await) }));
    }

    async fn opened(
        &mut self,
        generation: u64,
        result: Result<Box<dyn Playback>, super::model::PlaybackError>,
    ) {
        if generation != self.generation {
            if let Ok(active) = result {
                close(active).await;
            }
            return;
        }
        match result {
            Ok(mut active) => {
                self.emit(HostEvent::Loading);
                self.setup = Some(active.setup(self.recovery));
                active.wake_with(self.wake.clone());
                // mpv opens the file at the resume point: no reading the opening, then seeking.
                let result = active.load(
                    self.window.clone(),
                    self.model.volume,
                    self.model.muted,
                    self.model.paused,
                    self.resume.take(),
                );
                self.active = Some(active);
                match result {
                    Err(PlaybackError::VideoOutput) => self.trouble = Some(Trouble::Renderer),
                    Err(error) => self.emit(HostEvent::Failed(error)),
                    Ok(()) => self.replay_settings(),
                }
            }
            Err(error) => self.emit(HostEvent::Failed(error)),
        }
    }

    /// Apply the remembered subtitle and output settings to the player just loaded. A refused
    /// property never stops playback.
    fn replay_settings(&mut self) {
        let Some(active) = &mut self.active else {
            return;
        };
        if let Some(output) = &self.output {
            let _ = active.command(&Command::Output(output.clone()));
        }
        if self.background {
            let _ = active.command(&Command::Background(true));
        }
        if self.sound != Default::default() {
            let _ = active.command(&Command::Sound(self.sound));
        }
        if self.listen {
            let _ = active.command(&Command::Listen(true));
        }
        if self.in_party {
            let _ = active.command(&Command::InParty(true));
        }
        if let Some(setup) = &self.subtitles {
            let _ = active.command(&Command::Subtitles(Box::new(setup.clone())));
        }
        // The source's own files first, then the addons'.
        let mut files = self
            .selection
            .as_ref()
            .and_then(|selection| {
                let group = selection.groups.get(selection.source.group)?;
                Some(selection.selected()?.subtitles(&group.name))
            })
            .unwrap_or_default();
        files.extend(self.addon_subtitles.iter().cloned());
        if !files.is_empty() {
            let _ = active.command(&Command::AddSubtitles(files));
        }
    }

    async fn control(&mut self, command: Command) {
        match command {
            Command::Background(background) => {
                self.background = background;
                if let Some(active) = &mut self.active {
                    let _ = active.command(&Command::Background(background));
                }
            }
            Command::Subtitles(setup) => {
                self.subtitles = Some((*setup).clone());
                if let Some(active) = &mut self.active {
                    let _ = active.command(&Command::Subtitles(setup));
                }
            }
            Command::Sound(sound) => {
                self.sound = sound;
                if let Some(active) = &mut self.active {
                    let _ = active.command(&Command::Sound(sound));
                }
            }
            Command::Output(properties) => {
                if let Some(active) = &mut self.active {
                    let _ = active.command(&Command::Output(properties.clone()));
                }
                self.output = Some(properties);
            }
            Command::AddSubtitles(files) => {
                // Files that arrive after Play are kept for retries and later sources too.
                self.addon_subtitles.extend(files.iter().cloned());
                if let Some(active) = &mut self.active {
                    let _ = active.command(&Command::AddSubtitles(files));
                }
            }
            Command::Attach(sender) => self.events = sender,
            Command::Shutdown(done) => {
                self.stop().await;
                while let Some((_, result)) = self.pending.next().await {
                    if let Ok(active) = result {
                        close(active).await;
                    }
                }
                self.backend.shutdown().await;
                self.selection = None;
                self.window = None;
                self.emit(HostEvent::Closed);
                let _ = done.send(());
            }
            Command::External(selection, events) => {
                self.stop().await;
                self.selection = None;
                self.window = None;
                let cancel = CancellationToken::new();
                self.cancel = Some(cancel.clone());
                self.external = Some(tokio::spawn(super::external::play(
                    self.backend.clone(),
                    *selection,
                    cancel,
                    events,
                )));
            }
            Command::Preload { source, resuming } => self.preload(source, resuming),
            Command::CancelPreload => self.cancel_preload(),
            Command::Start { window, selection } => {
                self.start(*selection, Some(window), false).await
            }
            #[cfg(test)]
            Command::Headless(selection) => self.start(*selection, None, false).await,
            Command::SwitchSource(source) => {
                if let Some(mut selection) = self.selection.clone() {
                    selection.source = source;
                    if selection.selected().is_none() {
                        return;
                    }
                    selection.start = StartMode::Resume(self.position);
                    self.forget_interruption();
                    self.start(selection, self.window.clone(), true).await;
                }
            }
            Command::NextSource => {
                if let (Some(mut selection), Some(source)) =
                    (self.selection.clone(), self.next_source())
                {
                    selection.source = source;
                    selection.start = StartMode::Resume(self.position);
                    self.forget_interruption();
                    self.start(selection, self.window.clone(), true).await;
                }
            }
            Command::Groups(groups) => {
                if let Some(selection) = &mut self.selection {
                    // `source` and `tried` point into the list this replaces.
                    selection.groups =
                        crate::playback::selection::keep_places(&selection.groups, groups);
                }
            }
            Command::Party(release) => self.party = release,
            Command::Listen(on) => {
                self.listen = on;
                if let Some(active) = &mut self.active {
                    let _ = active.command(&Command::Listen(on));
                }
            }
            Command::InParty(on) => {
                self.in_party = on;
                if let Some(active) = &mut self.active {
                    let _ = active.command(&Command::InParty(on));
                }
            }
            Command::Retry => {
                if let Some(mut selection) = self.selection.clone() {
                    selection.start = StartMode::Resume(self.position);
                    self.forget_interruption();
                    self.start(selection, self.window.clone(), true).await;
                }
            }
            Command::RetryTorrent => {
                if self.model.status == Status::NoPeers
                    && let Some(mut selection) = self.selection.clone()
                {
                    selection.start = StartMode::Resume(self.position);
                    self.forget_interruption();
                    self.start(selection, self.window.clone(), true).await;
                }
            }
            Command::Stop => {
                self.stop().await;
                self.selection = None;
                self.window = None;
                self.emit(HostEvent::Closed);
            }
            command => self.player_command(command).await,
        }
    }

    async fn run(mut self, mut incoming: tokio::sync::mpsc::UnboundedReceiver<Command>) {
        // When the player is next looked at. Between events, commands and the second's round of
        // statistics nothing runs.
        let mut look: Option<Instant> = None;
        let mut woken = false;
        let mut looked = Instant::now();
        let mut stats = tokio::time::interval(Duration::from_secs(1));
        stats.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                command = incoming.recv() => match command {
                    Some(command) => {
                        self.control(command).await;
                        self.wake.notify_one();
                    }
                    None => break,
                },
                Some((generation, result)) = self.pending.next(), if !self.pending.is_empty() => {
                    self.opened(generation, result).await;
                    self.wake.notify_one();
                }
                () = self.wake.notified(), if !woken => {
                    woken = true;
                    look = Some(Instant::now().max(looked + LOOK_GAP));
                }
                () = tokio::time::sleep_until(look.unwrap_or(looked)), if look.is_some() => {
                    if self.active.is_some() {
                        self.tick().await;
                    }
                    (woken, looked) = (false, Instant::now());
                    look = (self.active.as_ref())
                        .is_some_and(|active| active.busy())
                        .then(|| looked + BUSY_EVERY);
                }
                _ = stats.tick(), if self.source_since.is_some() || self.active.is_some() => {
                    self.poll_stats();
                    self.wake.notify_one();
                }
            }
            if let Some(trouble) = self.trouble.take() {
                self.recover(trouble).await;
            }
            if self.ended_early {
                self.reopen().await;
            }
            if self.link_dead {
                self.move_on().await;
            }
            if self.fallback_due.is_some() {
                self.fall_back().await;
            }
        }
        self.stop().await;
        while let Some((_, result)) = self.pending.next().await {
            if let Ok(active) = result {
                close(active).await;
            }
        }
        self.backend.shutdown().await;
    }
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;

#[path = "host_events.rs"]
mod events;
