#[cfg(target_os = "macos")]
use crate::options::{HEADROOM_OPTIONS, LOW_HEADROOM_OPTIONS};
use crate::{
    MpvError, MpvValue, PlayerEvent, PlayerOptions, PropertyValue, SeekMode, SoundProblem,
    events::{Properties, fingerprint},
    ffi::{Api, Client, Wake},
    options::{AUDIO_LABEL, audio_filter},
    sound::{self, Tap},
    updates::Updates,
};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

/// How long the worker sleeps with nothing to do. Commands and mpv's events wake it at once; only
/// what nobody announces, a window on another screen or a lost graphics device, waits for this.
const IDLE: Duration = Duration::from_millis(500);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// Reply userdata of the filter that listens, which the worker does not wait on.
const SOUND_REPLY: u64 = 2;
/// The same for the audio chain: refused, the film plays as it is.
const CHAIN_REPLY: u64 = 3;
/// The same for the first `sub-add`. Each later one takes the next number, so a failure names
/// its own file however many are loading.
const SUBTITLE_REPLIES: u64 = 16;
/// Largest subtitle [`Player::add_subtitle_text`] takes.
const MAX_SUBTITLE_TEXT: usize = 8 * 1024 * 1024;

/// Runtime loader namespace. Load on an application background thread.
pub struct Mpv;

impl Mpv {
    /// Loads only the canonical full library path. `None` selects the executable's
    /// directory (on macOS, the bundle's `Frameworks` first); this does not search
    /// PATH or read `PANORAMA_LIBMPV_DIR` implicitly.
    /// Filesystem access and the OS loader are synchronous startup operations.
    pub fn load_library(dir: Option<&Path>) -> Result<MpvLibrary, MpvError> {
        Api::load(dir).map(|api| MpvLibrary { api })
    }
}

/// Resolved runtime functions; retained until every player has terminated.
#[derive(Clone)]
pub struct MpvLibrary {
    api: Arc<Api>,
}

enum Request {
    Command(Vec<String>),
    /// `sub-add` of the file `source` names: its failure is the subtitle's, reported as
    /// `SubtitleFailed`, not playback's.
    Subtitle {
        source: u64,
        args: Vec<String>,
    },
    Property(String, PropertyValue),
    Properties(Vec<(String, PropertyValue)>),
    Listen(bool),
    Processing {
        night: bool,
        boost: bool,
    },
}

/// Non-blocking command sender. The worker owns all playback operations.
/// Startup failures arrive as `Error`, followed by `Shutdown`.
pub struct Player {
    commands: Sender<Request>,
    events: Option<Receiver<PlayerEvent>>,
    updates: Updates,
    stopping: Arc<AtomicBool>,
    wake: Arc<Wake>,
    done: Option<Receiver<Result<(), MpvError>>>,
    terminal: Arc<AtomicBool>,
}

impl MpvLibrary {
    /// Starts a muted, looping `http(s)` clip drawn into memory at about `width`×`height`
    /// pixels, for video composited inside the interface, at `from` seconds or from its
    /// start. A `paused` clip holds its first frame until [`crate::Clip::resume`].
    /// Returns at once.
    pub fn clip(
        &self,
        url: &str,
        width: u32,
        height: u32,
        from: Option<f64>,
        paused: bool,
    ) -> Result<crate::Clip, MpvError> {
        crate::ffi::clip::start(&self.api, url, width, height, from, paused)
    }

    /// Starts initialization on the event thread and returns immediately.
    /// `Ready` confirms initialization. Commands may be queued before readiness.
    pub fn create(&self, options: PlayerOptions) -> Result<Player, MpvError> {
        for (name, value) in &options.extra {
            if !EXTRA_OPTIONS.contains(&name.as_str()) {
                return Err(MpvError::InvalidArgument);
            }
            validate(value)?;
        }
        let (commands, incoming) = mpsc::channel();
        let (updates, events) = mpsc::channel();
        let updates = Updates::from(updates);
        let (completed, done) = mpsc::channel();
        let stopping = Arc::new(AtomicBool::new(false));
        let wake = Arc::new(Wake::default());
        let terminal = Arc::new(AtomicBool::new(false));
        let api = self.api.clone();
        let worker_stop = stopping.clone();
        let worker_wake = wake.clone();
        let worker_updates = updates.clone();
        let worker = thread::Builder::new()
            .name("panorama-mpv-events".into())
            .spawn(move || {
                run(
                    api,
                    options,
                    incoming,
                    worker_updates,
                    worker_stop,
                    worker_wake,
                )
            })
            .map_err(|_| MpvError::Thread)?;
        let cleanup_wake = wake.clone();
        let cleanup_updates = updates.clone();
        let cleanup_terminal = terminal.clone();
        if thread::Builder::new()
            .name("panorama-mpv-teardown".into())
            .spawn(move || {
                let result = worker.join();
                cleanup_wake.disable();
                let status = match result {
                    Ok(client) => {
                        drop(client);
                        Ok(())
                    }
                    Err(_) => Err(MpvError::Thread),
                };
                let _ = completed.send(status);
                shutdown_event(&cleanup_updates, &cleanup_terminal);
            })
            .is_err()
        {
            stopping.store(true, Ordering::Release);
            wake.signal();
            return Err(MpvError::Thread);
        }
        Ok(Player {
            commands,
            events: Some(events),
            updates,
            stopping,
            wake,
            done: Some(done),
            terminal,
        })
    }
}

impl Player {
    /// Takes the single event receiver. Repeated calls return `EventsTaken`.
    pub fn events(&mut self) -> Result<Receiver<PlayerEvent>, MpvError> {
        self.events.take().ok_or(MpvError::EventsTaken)
    }

    /// Calls `hook` after each event is queued, and once for any queued before, so the receiver
    /// can sleep in between. It runs on the player's threads and must return at once.
    pub fn on_event(&self, hook: impl Fn() + Send + Sync + 'static) {
        self.updates.on_event(Box::new(hook));
    }

    /// Queues replacement playback. Input is never included in logs or errors.
    pub fn load(&self, url: &str) -> Result<(), MpvError> {
        self.load_at(url, None)
    }
    /// Queues replacement playback opening at `start` seconds, so a resume reads from its
    /// position instead of buffering the opening and seeking. The per-file option is built
    /// here from a number, never from caller text.
    pub fn load_at(&self, url: &str, start: Option<f64>) -> Result<(), MpvError> {
        match start.filter(|start| start.is_finite() && *start > 0.0) {
            Some(start) => {
                self.command(&["loadfile", url, "replace", "-1", &format!("start={start}")])
            }
            None => self.command(&["loadfile", url, "replace"]),
        }
    }
    /// Queues stop without closing the player.
    pub fn stop(&self) -> Result<(), MpvError> {
        self.command(&["stop"])
    }
    /// Queues user pause state.
    pub fn set_pause(&self, paused: bool) -> Result<(), MpvError> {
        self.property("pause", paused)
    }
    /// Queues a finite, exact seek. Absolute positions must be non-negative.
    pub fn seek(&self, seconds: f64, mode: SeekMode) -> Result<(), MpvError> {
        if !seconds.is_finite() || (matches!(mode, SeekMode::Absolute) && seconds < 0.0) {
            return Err(MpvError::InvalidArgument);
        }
        self.command(&[
            "seek",
            &seconds.to_string(),
            match mode {
                SeekMode::Absolute => "absolute+exact",
                SeekMode::Relative => "relative+exact",
            },
        ])
    }
    /// Queues a scalar property named in `PROPERTIES`; others are rejected as
    /// `InvalidArgument`. Runtime failures arrive as sanitized `Error` events.
    pub fn set_property<T: MpvValue>(&self, name: &str, value: T) -> Result<(), MpvError> {
        if !PROPERTIES.contains(&name) {
            return Err(MpvError::InvalidArgument);
        }
        self.property(name, value)
    }
    /// Queues how many bytes mpv may hold ahead of and behind the picture. Typed, as mpv
    /// refuses a byte size given as a floating-point number and only says so in an event.
    pub fn set_buffer_limits(&self, ahead: u64, behind: u64) -> Result<(), MpvError> {
        let bytes = |limit| i64::try_from(limit).map_err(|_| MpvError::InvalidArgument);
        self.property("demuxer-max-bytes", bytes(ahead)?)?;
        self.property("demuxer-max-back-bytes", bytes(behind)?)
    }
    /// Queues pause toggling.
    pub fn toggle_pause(&self) -> Result<(), MpvError> {
        self.command(&["cycle", "pause"])
    }
    /// Queues an internal argv command, copied before return. Callers outside this
    /// crate use typed methods: mpv's command grammar (prefixes, quoting, per-file
    /// option lists) could otherwise reach `wid`.
    fn command(&self, args: &[&str]) -> Result<(), MpvError> {
        if args.is_empty() {
            return Err(MpvError::InvalidArgument);
        }
        for arg in args {
            validate(arg)?;
        }
        self.send(Request::Command(
            args.iter().map(|s| (*s).to_owned()).collect(),
        ))
    }
    /// Selects audio by ID, or disables audio with `None`.
    pub fn set_audio_track(&self, id: Option<i64>) -> Result<(), MpvError> {
        self.track("aid", id)
    }
    /// Selects subtitles by ID, or disables them with `None`.
    pub fn set_subtitle_track(&self, id: Option<i64>) -> Result<(), MpvError> {
        self.track("sid", id)
    }
    /// Adds a remote subtitle file to the loaded file without selecting it. Only `http(s)`
    /// URLs are accepted, so an addon cannot point mpv at local files or other protocols.
    /// Call after the file has loaded: mpv refuses tracks while nothing plays.
    /// Returns the [`crate::Track::source`] its track will have.
    pub fn add_subtitle(&self, url: &str, title: &str, lang: &str) -> Result<u64, MpvError> {
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err(MpvError::InvalidArgument);
        }
        self.sub_add(url, title, lang)
    }
    /// Adds a subtitle held in memory, also without selecting it, and returns the
    /// [`crate::Track::source`] its track will have. The text never touches the disk. Only
    /// SubRip and WebVTT are taken: mpv trusts what it is handed in memory, and would follow
    /// the addresses in a playlist.
    pub fn add_subtitle_text(&self, text: &[u8], title: &str, lang: &str) -> Result<u64, MpvError> {
        if text.len() > MAX_SUBTITLE_TEXT || !opens_as_subtitle(text) {
            return Err(MpvError::InvalidArgument);
        }
        // Hex, as mpv takes commands as UTF-8 and a subtitle may be in an older encoding.
        let digit = |value: u8| char::from(b"0123456789abcdef"[usize::from(value)]);
        let mut url = String::with_capacity(6 + text.len() * 2);
        url.push_str("hex://");
        url.extend(text.iter().flat_map(|b| [digit(b >> 4), digit(b & 15)]));
        self.sub_add(&url, title, lang)
    }
    fn sub_add(&self, url: &str, title: &str, lang: &str) -> Result<u64, MpvError> {
        let args = ["sub-add", url, "auto", title, lang];
        for arg in args {
            validate(arg)?;
        }
        let source = fingerprint(url);
        self.send(Request::Subtitle {
            source,
            args: args.iter().map(|s| (*s).to_owned()).collect(),
        })?;
        Ok(source)
    }
    /// Takes an added subtitle off the loaded file. One built into the film stays.
    pub fn remove_subtitle(&self, id: i64) -> Result<(), MpvError> {
        self.command(&["sub-remove", &id.to_string()])
    }
    /// Queues volume in the inclusive range 0 through 100. Louder is `set_processing`'s boost,
    /// which can't clip.
    pub fn set_volume(&self, volume: f64) -> Result<(), MpvError> {
        if !(0.0..=100.0).contains(&volume) {
            return Err(MpvError::InvalidArgument);
        }
        self.property("volume", volume)
    }
    /// Applies the subtitle fallback style in one ordered batch.
    /// Text cue rendering in PR 3.3 may override mpv visibility explicitly.
    pub fn set_subtitle_style(&self, style: crate::SubtitleStyle) -> Result<(), MpvError> {
        self.send(Request::Properties(style.properties()?))
    }
    /// Whether to report the loudness of the film's own audio as `Sound` events. What plays
    /// is never changed by it. It starts once a file plays, and stays off while a receiver
    /// decodes the audio.
    pub fn listen(&self, on: bool) -> Result<(), MpvError> {
        self.send(Request::Listen(on))
    }
    /// Night mode, which evens out quiet and loud passages, and a boost that makes everything
    /// louder. Like listening, both start once a file plays, and stay off while a receiver
    /// decodes the audio.
    pub fn set_processing(&self, night: bool, boost: bool) -> Result<(), MpvError> {
        self.send(Request::Processing { night, boost })
    }
    /// Signals stop and wakeup, then returns a completion receiver immediately.
    /// Poll it off GPUI; the two-second deadline includes event-thread join and
    /// termination. On timeout, the detached teardown worker retains the runtime
    /// and HWND until mpv returns. Keep the parent alive and pumping messages.
    pub fn close(mut self) -> Receiver<Result<(), MpvError>> {
        self.begin_close()
    }

    fn track(&self, name: &str, id: Option<i64>) -> Result<(), MpvError> {
        if id.is_some_and(|id| id <= 0) {
            return Err(MpvError::InvalidArgument);
        }
        self.property(
            name,
            id.map(|id| id.to_string()).unwrap_or_else(|| "no".into()),
        )
    }

    fn property<T: MpvValue>(&self, name: &str, value: T) -> Result<(), MpvError> {
        self.send(Request::Property(name.to_owned(), value.into_mpv_value()?))
    }

    fn send(&self, request: Request) -> Result<(), MpvError> {
        if self.stopping.load(Ordering::Acquire) {
            return Err(MpvError::Closed);
        }
        self.commands.send(request).map_err(|_| MpvError::Closed)?;
        self.wake.signal();
        Ok(())
    }

    fn begin_close(&mut self) -> Receiver<Result<(), MpvError>> {
        self.begin_close_with_timeout(CLOSE_TIMEOUT)
    }

    fn begin_close_with_timeout(&mut self, timeout: Duration) -> Receiver<Result<(), MpvError>> {
        self.stopping.store(true, Ordering::Release);
        self.wake.signal();
        let (completed, result) = mpsc::channel();
        if let Some(done) = self.done.take() {
            let updates = self.updates.clone();
            let terminal = self.terminal.clone();
            let _ = thread::Builder::new()
                .name("panorama-mpv-close-deadline".into())
                .spawn(move || {
                    let status = match done.recv_timeout(timeout) {
                        Ok(status) => status,
                        Err(mpsc::RecvTimeoutError::Timeout) => Err(MpvError::ShutdownTimeout),
                        Err(mpsc::RecvTimeoutError::Disconnected) => Err(MpvError::Thread),
                    };
                    if status == Err(MpvError::ShutdownTimeout) {
                        let _ = updates.send(PlayerEvent::Error(MpvError::ShutdownTimeout));
                    } else {
                        shutdown_event(&updates, &terminal);
                    }
                    let _ = completed.send(status);
                });
        }
        result
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if self.done.is_some() {
            drop(self.begin_close());
        }
    }
}

/// How long the output takes to settle after a change that can reopen it. Until then the
/// channels mpv reports may still be the old ones.
const SETTLE: Duration = Duration::from_millis(500);

/// Keeps [`audio_filter`] in step with what was asked, under the same conditions as the
/// listening filter: only while a file plays, never under passthrough.
#[derive(Default)]
struct Chain {
    night: bool,
    boost: bool,
    /// How many channels the film is folded into here, as it has more than the output.
    fold: Option<i64>,
    source: Option<i64>,
    output: Option<i64>,
    /// The device and layout last asked for.
    device: Option<String>,
    layout: Option<String>,
    /// When to look at the channels again.
    settles: Option<Instant>,
    /// The filter mpv holds.
    on: Option<String>,
    refused: bool,
}

impl Chain {
    /// The channels as mpv last reported them.
    fn heard(&mut self, source: Option<i64>, output: Option<i64>, now: Instant) {
        if (self.source, self.output) != (source, output) {
            (self.source, self.output) = (source, output);
            // With no filter on, nothing is folded to mislead, and a boost can't wait.
            let wait = if self.boost && self.on.is_none() {
                Duration::ZERO
            } else {
                SETTLE
            };
            self.settles = Some(now + wait);
        }
    }

    /// Another device or layout may take every channel. While folded the output never reports
    /// more than it is given, so the film is unfolded to find out.
    fn output_set(&mut self, name: &str, value: &str, now: Instant) {
        let last = match name {
            "audio-device" => &mut self.device,
            "audio-channels" => &mut self.layout,
            _ => return,
        };
        if last.as_deref() != Some(value) {
            *last = Some(value.to_owned());
            self.fold = self.exceeding(self.asked());
            self.settles = Some(now + SETTLE);
        }
    }

    /// The channels of the layout asked for; `None` leaves them to the output.
    fn asked(&self) -> Option<i64> {
        match self.layout.as_deref()? {
            "mono" => Some(1),
            "stereo" => Some(2),
            "5.1" => Some(6),
            "7.1" => Some(8),
            _ => None,
        }
    }

    /// `room`, when the film has more channels than that.
    fn exceeding(&self, room: Option<i64>) -> Option<i64> {
        room.filter(|room| *room > 0 && self.source.is_some_and(|channels| channels > *room))
    }

    /// Settles whether to fold, once the reported channels can be believed.
    fn settle(&mut self, now: Instant) -> bool {
        if self.settles.is_none_or(|at| now < at) {
            return false;
        }
        self.settles = None;
        let room = [self.fold, self.output, self.asked()];
        self.fold = self.exceeding(room.into_iter().flatten().filter(|room| *room > 0).min());
        true
    }

    fn lift(&mut self, client: &Client) {
        if self.on.take().is_some() {
            let args = ["af".into(), "remove".into(), AUDIO_LABEL.into()];
            let _ = client.command_tagged(&args, CHAIN_REPLY);
        }
    }

    fn sync(&mut self, client: &Client, ear: &Ear) {
        // A boost ahead of mpv's own fold would clip, so it first goes on once it is known
        // whether there is one to make.
        let unheard =
            self.boost && self.on.is_none() && (self.source.is_none() || self.output.is_none());
        let wanted = (ear.playing && !ear.passthrough && !self.refused && !unheard)
            .then(|| audio_filter(self.fold, self.night, self.boost))
            .flatten();
        if wanted == self.on {
            return;
        }
        let Some(filter) = wanted else {
            self.lift(client);
            return;
        };
        // One with the same label is replaced where it stands.
        let args = ["af".into(), "add".into(), filter.clone()];
        self.on = client
            .command_tagged(&args, CHAIN_REPLY)
            .is_ok()
            .then_some(filter);
    }
}

/// The screen the picture is on, on macOS: one with little HDR headroom has HDR mapped here
/// rather than by the system, and the window can move between the two mid-film.
#[cfg(target_os = "macos")]
struct Screen {
    low: bool,
    /// The signalling last asked for, which a screen with little headroom overrides.
    hint: String,
}

#[cfg(target_os = "macos")]
impl Screen {
    fn new(options: &PlayerOptions) -> Self {
        Self {
            low: low_headroom(options),
            hint: "auto".into(),
        }
    }

    fn asked(&mut self, name: &str, value: &PropertyValue) {
        if let ("target-colorspace-hint", PropertyValue::String(hint)) = (name, value) {
            self.hint.clone_from(hint);
        }
    }

    /// The properties to set once the window is on another kind of screen.
    fn moved(&mut self, low: bool) -> Vec<(String, PropertyValue)> {
        if std::mem::replace(&mut self.low, low) == low {
            return Vec::new();
        }
        let options = if low {
            LOW_HEADROOM_OPTIONS
        } else {
            HEADROOM_OPTIONS
        };
        options
            .iter()
            .copied()
            .chain((!low).then_some(("target-colorspace-hint", self.hint.as_str())))
            .map(|(name, value)| (name.to_owned(), PropertyValue::String(value.to_owned())))
            .collect()
    }
}

#[cfg(target_os = "macos")]
fn low_headroom(options: &PlayerOptions) -> bool {
    (options.wid.as_ref()).is_some_and(|window| window.lease.low_headroom())
}

/// Keeps the listening filter in step with what was asked and what can be heard.
struct Ear {
    tap: Option<Tap>,
    wanted: bool,
    /// mpv holds the filter.
    on: bool,
    /// A file plays, so mpv checks the filter as it is added. One given to it earlier would
    /// instead cost the next file its audio if it didn't work.
    playing: bool,
    passthrough: bool,
    refused: bool,
}

impl Ear {
    fn new(options: &PlayerOptions) -> Self {
        Self {
            tap: None,
            wanted: false,
            on: false,
            playing: false,
            passthrough: options
                .extra
                .iter()
                .any(|(name, value)| name == "audio-spdif" && !value.is_empty()),
            refused: false,
        }
    }

    fn sync(&mut self, client: &Client, updates: &Updates) {
        let wanted = self.wanted && self.playing && !self.passthrough && !self.refused;
        if wanted == self.on {
            return;
        }
        if !wanted {
            self.on = false;
            let _ = client.command_tagged(
                &["af".into(), "remove".into(), sound::LABEL.into()],
                SOUND_REPLY,
            );
            return;
        }
        if self.tap.is_none() {
            self.tap = Tap::start(updates.clone()).ok();
        }
        self.on = self.tap.as_ref().is_some_and(|tap| {
            let args = ["af".into(), "add".into(), tap.filter()];
            client.command_tagged(&args, SOUND_REPLY).is_ok()
        });
        if !self.on {
            self.refuse(updates);
        }
    }

    fn refuse(&mut self, updates: &Updates) {
        self.on = false;
        self.refused = true;
        self.explain(updates);
    }

    fn explain(&self, updates: &Updates) {
        let problem = if self.passthrough {
            SoundProblem::Passthrough
        } else if self.refused {
            SoundProblem::Unsupported
        } else {
            return;
        };
        if self.wanted {
            let _ = updates.send(PlayerEvent::SoundUnavailable(problem));
        }
    }
}

fn run(
    api: Arc<Api>,
    options: PlayerOptions,
    incoming: Receiver<Request>,
    updates: Updates,
    stopping: Arc<AtomicBool>,
    wake: Arc<Wake>,
) -> Option<Arc<Client>> {
    let client = match api.create(options.wid.clone()) {
        Ok(client) => client,
        Err(error) => {
            let _ = updates.send(PlayerEvent::Error(error));
            return None;
        }
    };
    wake.register(&client);
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if let Err(error) = client.initialize(&options) {
            let _ = updates.send(PlayerEvent::Error(error));
            return;
        }
        let _ = updates.send(PlayerEvent::Ready);
        let mut properties = Properties::default();
        // A request awaits its reply; the next waits so mpv applies them in order.
        let mut pending = false;
        // Only a refused load stops playback. A seek or property mpv refuses (a seek before
        // the file opens, a track that is gone) leaves the film playing.
        let mut loading = false;
        let mut seeking = false;
        let mut batch = std::collections::VecDeque::new();
        let mut ear = Ear::new(&options);
        let mut chain = Chain::default();
        #[cfg(target_os = "macos")]
        let mut screen = Screen::new(&options);
        #[cfg(windows)]
        let mut gpu = (options.wid.as_ref())
            .map(|_| crate::gpu_watch::GpuWatch::<crate::win32::WatchedDevice>::Idle);
        // The file behind each `sub-add` so far, by its reply number.
        let mut subtitles = Vec::new();
        while !stopping.load(Ordering::Acquire) {
            #[cfg(target_os = "macos")]
            batch.extend(screen.moved(low_headroom(&options)));
            #[cfg(windows)]
            if let Some(gpu) = &mut gpu
                && gpu.poll(Instant::now())
            {
                let _ = updates.send(PlayerEvent::DeviceLost);
            }
            // A request mpv refused outright has no reply to wait for, and more may be queued.
            let mut refused = false;
            if !pending {
                let next = if let Some((name, value)) = batch.pop_front() {
                    Some(Request::Property(name, value))
                } else {
                    let request = incoming.try_recv().ok();
                    #[cfg(target_os = "macos")]
                    if let Some(Request::Property(name, value)) = &request {
                        screen.asked(name, value);
                    }
                    request
                };
                let result = match next {
                    Some(Request::Command(args)) => {
                        loading = args.first().is_some_and(|name| name == "loadfile");
                        seeking = args.first().is_some_and(|name| name == "seek");
                        if loading {
                            ear.playing = false;
                            ear.sync(&client, &updates);
                            chain.sync(&client, &ear);
                        }
                        Some(client.command(&args))
                    }
                    Some(Request::Property(name, mut value)) => {
                        loading = false;
                        seeking = false;
                        // The filter can't read a stream meant for a receiver and would drop
                        // its first frame, so it goes before passthrough comes on.
                        if let ("audio-spdif", PropertyValue::String(codecs)) =
                            (name.as_str(), &value)
                        {
                            ear.passthrough = !codecs.is_empty();
                            ear.sync(&client, &updates);
                            ear.explain(&updates);
                        }
                        if let PropertyValue::String(value) = &value {
                            chain.output_set(&name, value, Instant::now());
                            chain.sync(&client, &ear);
                        }
                        Some(client.set(&name, &mut value))
                    }
                    Some(Request::Properties(values)) => {
                        batch.extend(values);
                        continue;
                    }
                    Some(Request::Processing { night, boost }) => {
                        (chain.night, chain.boost) = (night, boost);
                        chain.sync(&client, &ear);
                        continue;
                    }
                    Some(Request::Listen(wanted)) => {
                        ear.wanted = wanted;
                        // Filters run in the order added: the party hears the film as it is,
                        // so the chain is taken off and put back after the listener.
                        chain.lift(&client);
                        ear.sync(&client, &updates);
                        chain.sync(&client, &ear);
                        ear.explain(&updates);
                        continue;
                    }
                    // `sub-add` replies only once its file has downloaded, which can take as
                    // long as the server likes, so nothing waits on it: a slow subtitle host
                    // would otherwise hold pause, seeks and track changes until it answered.
                    Some(Request::Subtitle { source, args }) => {
                        let tag = SUBTITLE_REPLIES + subtitles.len() as u64;
                        subtitles.push(source);
                        if client.command_tagged(&args, tag).is_err() {
                            let _ = updates.send(PlayerEvent::SubtitleFailed { source });
                        }
                        continue;
                    }
                    None => None,
                };
                if let Some(result) = result {
                    pending = result.is_ok();
                    refused = !pending;
                    if let Err(error) = result {
                        let _ = updates.send(PlayerEvent::Error(error));
                    }
                }
            }
            let wait = if refused {
                Duration::ZERO
            } else {
                chain.settles.map_or(IDLE, |at| {
                    at.saturating_duration_since(Instant::now()).min(IDLE)
                })
            };
            let received = client.receive(&mut properties, wait);
            let subtitle_reply = received
                .tag
                .checked_sub(SUBTITLE_REPLIES)
                .filter(|_| received.reply)
                .and_then(|index| subtitles.get(index as usize).copied());
            let sound_reply = received.reply && received.tag == SOUND_REPLY;
            let chain_reply = received.reply && received.tag == CHAIN_REPLY;
            if received.reply && subtitle_reply.is_none() && !sound_reply && !chain_reply {
                pending = false;
            }
            let now = Instant::now();
            chain.heard(properties.source_channels, properties.output_channels, now);
            if chain.settle(now) {
                chain.sync(&client, &ear);
            }
            for event in received.events {
                if event == PlayerEvent::PlaybackRestart {
                    ear.playing = true;
                    ear.sync(&client, &updates);
                    chain.sync(&client, &ear);
                }
                #[cfg(windows)]
                if let Some(gpu) = &mut gpu {
                    match &event {
                        PlayerEvent::VideoOutput(Some(_)) => gpu.opened(),
                        // A restarting driver, not this renderer, failed: the loss is told
                        // instead, so no fallback is saved for it.
                        PlayerEvent::Error(_)
                        | PlayerEvent::EndFile {
                            reason: crate::EndReason::Error(_),
                            ..
                        } if subtitle_reply.is_none() && gpu.interrupted(now) => continue,
                        _ => {}
                    }
                }
                if let (PlayerEvent::Error(_), Some(source)) = (&event, subtitle_reply) {
                    let _ = updates.send(PlayerEvent::SubtitleFailed { source });
                    continue;
                }
                let _ = updates.send(match event {
                    PlayerEvent::Error(_) if chain_reply => {
                        chain.refused = true;
                        chain.lift(&client);
                        continue;
                    }
                    PlayerEvent::Error(_) if sound_reply => {
                        if ear.on {
                            ear.refuse(&updates);
                        }
                        continue;
                    }
                    PlayerEvent::Error(_) if received.reply && seeking => PlayerEvent::SeekRefused,
                    PlayerEvent::Error(_) if received.reply && !loading => continue,
                    event => event,
                });
            }
            if received.shutdown {
                break;
            }
        }
        let _ = client.command(&["stop".into()]);
    }));
    if outcome.is_err() {
        let _ = updates.send(PlayerEvent::Error(MpvError::Thread));
    }
    Some(client)
}

/// Options `PlayerOptions::extra` accepts. On macOS mpv dereferences `wid` as the
/// surface lease, and `include`, `profile`, `config-dir` or an IPC client can rewrite
/// it, so callers get closed lists rather than mpv's option and command grammar.
pub const EXTRA_OPTIONS: &[&str] = &[
    "alang",
    "allow-delayed-peak-detect",
    "cache-secs",
    "ao",
    "audio-files",
    "cache-pause-wait",
    "correct-downscaling",
    "cscale",
    "d3d11-flip",
    "deband",
    "deinterlace",
    "demuxer-max-bytes",
    "dscale",
    "gpu-shader-cache-dir",
    "hdr-compute-peak",
    "http-proxy",
    "hwdec",
    "keep-open",
    "linear-downscaling",
    "network-timeout",
    "scale",
    "sid",
    "sigmoid-upscaling",
    "sub-font",
    "sub-fonts-dir",
    "vo",
];

/// Properties `Player::set_property` accepts; see `EXTRA_OPTIONS`.
pub const PROPERTIES: &[&str] = &[
    "audio-delay",
    "audio-channels",
    "audio-device",
    "audio-spdif",
    "cache-pause-wait",
    "deinterlace",
    "icc-profile-auto",
    "mute",
    "speed",
    "sub-visibility",
    "target-colorspace-hint",
    "target-colorspace-hint-mode",
    "target-prim",
    "target-trc",
    "video-sync",
];

/// Most of a line FFmpeg reads to tell what a file is.
const PROBED_LINE: usize = 63;
/// How much of the file must be enough to tell. mpv hands FFmpeg 2 KiB at first, and a file it
/// couldn't tell from those would be tried as other formats before more is read.
const PROBED_HEAD: usize = 1024;

/// Whether a player reading these first bytes would take them for SubRip or WebVTT and nothing
/// else: `WEBVTT`, or a cue's number with its times on the next line. This follows FFmpeg's own
/// checks and is never looser, as what those turn down is tried as every other format. Like
/// them, it takes anything after the number or after the end time.
pub fn opens_as_subtitle(file: &[u8]) -> bool {
    let text = file.strip_prefix(b"\xef\xbb\xbf").unwrap_or(file);
    if let Some(rest) = text.strip_prefix(b"WEBVTT") {
        return matches!(rest.first(), None | Some(b'\n' | b'\r' | b' ' | b'\t'));
    }
    let line_end = |byte: &u8| matches!(byte, b'\n' | b'\r');
    let start = text.iter().position(|byte| !line_end(byte)).unwrap_or(0);
    let text = &text[start..];
    let Some(end) = text.iter().position(line_end) else {
        return false;
    };
    let (number, rest) = text.split_at(end);
    let rest = &rest[if rest.starts_with(b"\r\n") { 2 } else { 1 }..];
    let times = rest.split(line_end).next().unwrap_or_default();
    let times = &times[..times.len().min(PROBED_LINE)];
    if file.len() - rest.len() + times.len() > PROBED_HEAD {
        return false;
    }
    // A longer first line runs on into what FFmpeg takes for the second.
    number.len() <= PROBED_LINE
        && after_number(number).is_some()
        && !number.contains(&0)
        && !times.contains(&0)
        && opens_with_times(times)
}

/// `start --> end` from the start of the line, with at least a space on each side of the arrow.
fn opens_with_times(line: &[u8]) -> bool {
    line.first().is_some_and(u8::is_ascii_digit)
        && line.windows(5).any(|part| part == b" --> ")
        && after_stamp(line)
            .and_then(|rest| rest.trim_ascii_start().strip_prefix(b"-->"))
            .and_then(after_stamp)
            .is_some()
}

/// What follows `hours:minutes:seconds,milliseconds`, of any length each.
fn after_stamp(text: &[u8]) -> Option<&[u8]> {
    let text = after_number(text)?.strip_prefix(b":")?;
    let text = after_number(text)?.strip_prefix(b":")?;
    let text = after_number(text)?;
    after_number(text.strip_prefix(b",").or(text.strip_prefix(b"."))?)
}

fn after_number(text: &[u8]) -> Option<&[u8]> {
    let text = text.trim_ascii_start();
    let digits = text.iter().take_while(|byte| byte.is_ascii_digit()).count();
    (digits > 0).then(|| &text[digits..])
}

fn validate(value: &str) -> Result<(), MpvError> {
    if value.contains('\0') {
        Err(MpvError::InvalidArgument)
    } else {
        Ok(())
    }
}

fn shutdown_event(updates: &Updates, terminal: &AtomicBool) {
    if !terminal.swap(true, Ordering::AcqRel) {
        let _ = updates.send(PlayerEvent::Shutdown);
    }
}

#[cfg(test)]
mod tests;
