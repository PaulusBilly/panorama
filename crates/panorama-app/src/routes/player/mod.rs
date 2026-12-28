mod chrome;
pub(crate) mod content;
mod controls;
mod cue_view;
mod edit;
mod focus;
mod follow;
mod input;
pub mod keyboard;
mod language;
mod measure;
mod media;
mod mirror;
mod overlays;
pub mod panel;
mod panel_motion;
mod panel_view;
mod panel_widgets;
mod party;
mod party_view;
mod picker;
pub mod pointer;
mod prefs_actions;
mod prefs_save;
mod prefs_ui;
mod range;
mod range_view;
mod samples;
mod settings_view;
mod skip;
#[cfg(test)]
mod sound_tests;
mod stepper_view;
pub(crate) mod subtitles;
mod subtitles_view;
pub(crate) use subtitles_view::styled_cue;
mod time;
pub(crate) mod up_next;
mod view;
mod widgets;

use crate::{
    app::AppShell,
    app_state::AppState,
    args::Args,
    playback::{
        health::Health,
        host::{Command, PlaybackHost},
        model::{HostEvent, PlaybackError, PlaybackModel},
        report::Kind,
        selection::{PlaybackSelection, SourceRef},
        surface::{SurfaceRect, physical_rect},
    },
    transition::Tween,
};
use chrome::Chrome;
use content::Content;
use futures::StreamExt;
use gpui::{Context, Entity, ScrollHandle, Subscription, Task, WeakEntity, Window};
use measure::Measures;
use mirror::Mirror;
use panel::Panels;
use panel_motion::PanelMotion;
use panorama_core::addons::StreamGroup;
use panorama_mpv::PlayerEvent;
use range::Scrub;
use std::{rc::Rc, sync::Arc, time::Instant};
use widgets::{Control, ControlMotion, Focuses};

struct SourcesCache {
    groups: Arc<Vec<StreamGroup>>,
    current: SourceRef,
    /// How a party guest's copies were judged.
    guest: Option<content::Guest>,
    content: Rc<Content>,
}

impl SourcesCache {
    /// Still valid for these inputs. The cache holds its `Arc`, so a pointer match cannot be a
    /// freed allocation reused by another list.
    fn fresh(
        &self,
        groups: &Arc<Vec<StreamGroup>>,
        current: SourceRef,
        guest: &Option<content::Guest>,
    ) -> bool {
        Arc::ptr_eq(&self.groups, groups) && self.current == current && self.guest == *guest
    }
}

pub struct Player {
    shell: WeakEntity<AppShell>,
    state: Entity<AppState>,
    args: Args,
    entry: u64,
    id: String,
    /// What the playback host reports; only its events change it.
    model: Mirror,
    fullscreen: bool,
    mounted: bool,
    /// Mounted only to say no source was found; an addon still answering may change that.
    sourceless: bool,
    external: Option<crate::playback::external::Status>,
    use_internal: bool,
    /// This player opened a film and has not been left since. A restart for the next episode
    /// keeps it, so leaving mid-lookup still closes the film for the party.
    opened: bool,
    /// The next episode, if this is an episode with one after it.
    next: Option<panorama_core::addons::Episode>,
    /// The line under the title naming the episode playing.
    episode_line: Option<String>,
    controls: crate::playback::controls::Controls,
    audio_delay_ms: i32,
    /// Whether this source's audio was already put in the language the show is watched in.
    audio_restored: bool,
    up_next: up_next::UpNext,
    /// When the intro, recap and credits play, as other viewers timed them.
    online: skip::Online,
    offer: skip::Offer,
    streak: up_next::Streak,
    party: party::PartyTap,
    surface_shown: bool,
    awake: crate::awake::Awake,
    focus: Focuses,
    motion: [ControlMotion; Control::COUNT],
    emphasis: [Tween; 2],
    hovered: [bool; 2],
    scrub: Scrub,
    volume_drag: bool,
    /// The last committed seek, until the host echoes it.
    seek_target: Option<f64>,
    /// A source switch asked for and not yet applied.
    pending_source: Option<SourceRef>,
    chrome: Chrome,
    shown: chrome::Shown,
    chrome_fade: Tween,
    chrome_wake: Option<Task<()>>,
    clock_wake: Option<Task<()>>,
    keyboard_active: bool,
    /// The centre play/pause mark: whether it shows play, and when the toggle happened.
    flash: Option<(bool, Instant)>,
    party_ui: party_view::PartyUi,
    people: Entity<party_view::People>,
    /// This player told the artwork cache to make room for the film.
    trims_artwork: bool,
    /// What the playback host last heard about which sources it may move to by itself.
    guarded: Option<panorama_core::party::PartyRelease>,
    pointer: pointer::Hider,
    reduced: bool,
    panels: Panels,
    panel_motion: PanelMotion,
    /// One per panel up to Settings, the Subtitles page under its tabs, then the party page.
    scrolls: [ScrollHandle; 6],
    /// The Subtitles tab indicator, in tabs from the first.
    tab_motion: Tween,
    ui: prefs_ui::PrefsUi,
    groups: Arc<Vec<StreamGroup>>,
    sources: Option<SourcesCache>,
    health: Health,
    samples: samples::Samples,
    /// Draws a sample that came too soon after the last one.
    sample_wake: Option<Task<()>>,
    dismissed: overlays::Dismissed,
    measures: Rc<Measures>,
    debug_ui_applied: bool,
    ui_settled: bool,
    launched: Instant,
    /// When the connection to the source dropped mid-film, while it stays down.
    reconnect: Option<(Instant, Task<()>)>,
    rect: Option<SurfaceRect>,
    #[cfg(any(windows, target_os = "macos"))]
    surface: Option<panorama_mpv::VideoSurface>,
    events: Option<Task<()>>,
    /// Addon subtitle files still being looked up when the play started.
    late_subtitles: Option<Task<()>>,
    /// External tracks mpv had when an addon's file was sent; set while it loads and others
    /// wait, so its selection reaches mpv ahead of their downloads.
    subtitle_wait: Option<usize>,
    /// External tracks mpv will have once every file sent so far loaded or failed.
    subtitles_expected: usize,
    /// The addons' files wait for their answer about this very file, so a subtitle made for the
    /// release wins the auto-pick; cleared by the first of it or after `MATCH_WAIT`.
    match_hold: bool,
    subtitle_match: Option<Task<()>>,
    media: media::Media,
    bounds: Option<Subscription>,
    activation: Option<Subscription>,
    visibility: Option<Subscription>,
    background: bool,
    blur: Option<Subscription>,
    edit_blur: Option<Subscription>,
    _shell: Subscription,
    /// Runs [`Player::follow`] after every change to this player.
    _follow: Subscription,
    _state: Subscription,
    _release: Subscription,
    _images: Subscription,
}

fn current_selection(state: &AppState, id: &str, args: &Args) -> Option<PlaybackSelection> {
    state
        .playback
        .selection
        .as_ref()
        .filter(|selection| selection.film.id == id)
        .cloned()
        .or_else(|| crate::playback::debug::selection(id, args))
}

impl Player {
    /// Let go of a focused control by handing focus back to the shell. A bare blur leaves the
    /// window with nothing focused, and then the shell's key handler, which runs the player's
    /// shortcuts, never sees a key. Deferred: the shell is mid-update when it hands the player a
    /// key, and reading it then panics.
    pub(super) fn release_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let shell = self.shell.clone();
        window.defer(cx, move |window, cx| match shell.upgrade() {
            Some(shell) => {
                let focus = shell.read(cx).focus.clone();
                window.focus(&focus, cx);
            }
            None => window.blur(cx),
        });
    }

    pub fn new(
        id: String,
        entry: u64,
        shell: WeakEntity<AppShell>,
        state: Entity<AppState>,
        args: Args,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let observer = shell
            .upgrade()
            .map(|shell| {
                cx.observe(&shell, |player, shell, cx| {
                    if !shell.read(cx).is_current(player.entry) {
                        player.unmount(cx);
                    }
                    cx.notify();
                })
            })
            .unwrap_or_else(|| cx.on_release(|_, _| {}));
        let release = cx.on_release(|player, cx| player.unmount(cx));
        let follow = cx.observe_in(&cx.entity(), window, |player, _, window, cx| {
            player.follow(window, cx);
        });
        // The shell is still opening this page, and the film may be picked right after.
        cx.defer_in(window, Self::follow);
        let images = cx.observe(&state.read(cx).images.clone(), |_, _, cx| cx.notify());
        let streams = cx.observe(&state, |player, _, cx| {
            player.sync_groups(cx);
            player.sync_episodes(cx);
            player.guard_fallbacks(false, cx);
            player.follow_host_tracks(cx);
            player.sync_listening(cx);
            player.sync_output(cx);
            cx.notify();
        });
        let selection = current_selection(state.read(cx), &id, &args);
        let mut model = Mirror::new(PlaybackModel::new(
            selection
                .as_ref()
                .map(|selection| selection.film.name.clone())
                .or_else(|| {
                    let launch = state.read(cx).playback.launch.as_ref();
                    launch.filter(|l| l.id == id).map(|l| l.film.name.clone())
                })
                .unwrap_or_default(),
            selection
                .as_ref()
                .map(|selection| selection.source)
                .unwrap_or_default(),
        ));
        model.apply(HostEvent::Resolving);
        let now = Instant::now();
        let people = gpui::AppContext::new(cx, |cx| party_view::People::new(state.clone(), cx));
        Self {
            people,
            shell,
            state,
            args,
            entry,
            id,
            model,
            fullscreen: false,
            mounted: false,
            sourceless: false,
            external: None,
            use_internal: false,
            opened: false,
            trims_artwork: false,
            next: None,
            episode_line: None,
            controls: Default::default(),
            audio_delay_ms: 0,
            audio_restored: false,
            up_next: Default::default(),
            online: Default::default(),
            offer: Default::default(),
            streak: Default::default(),
            party: Default::default(),
            surface_shown: false,
            awake: Default::default(),
            focus: Focuses::new(cx),
            motion: [ControlMotion::new(); Control::COUNT],
            emphasis: [Tween::fixed(0.0); 2],
            hovered: [false; 2],
            scrub: Scrub::default(),
            volume_drag: false,
            seek_target: None,
            pending_source: None,
            chrome: Chrome::new(now),
            shown: chrome::Shown {
                top: true,
                bottom: true,
                pointer: true,
            },
            chrome_fade: Tween::fixed(1.0),
            chrome_wake: None,
            clock_wake: None,
            keyboard_active: false,
            flash: None,
            party_ui: Default::default(),
            guarded: None,
            pointer: pointer::Hider::default(),
            reduced: true,
            panels: Panels::default(),
            panel_motion: PanelMotion::default(),
            scrolls: std::array::from_fn(|_| ScrollHandle::new()),
            tab_motion: Tween::fixed(0.0),
            ui: prefs_ui::PrefsUi::new(),
            groups: selection
                .map(|selection| selection.groups)
                .unwrap_or_default(),
            sources: None,
            health: Health::default(),
            samples: Default::default(),
            sample_wake: None,
            dismissed: Default::default(),
            measures: Rc::default(),
            debug_ui_applied: false,
            ui_settled: false,
            launched: now,
            reconnect: None,
            rect: None,
            #[cfg(any(windows, target_os = "macos"))]
            surface: None,
            events: None,
            late_subtitles: None,
            subtitle_wait: None,
            subtitles_expected: 0,
            match_hold: false,
            subtitle_match: None,
            media: Default::default(),
            bounds: None,
            activation: None,
            visibility: None,
            background: false,
            blur: None,
            edit_blur: None,
            _shell: observer,
            _follow: follow,
            _state: streams,
            _release: release,
            _images: images,
        }
    }

    fn toggle_will_play(&self, cx: &gpui::App) -> bool {
        let resumes = self
            .state
            .read(cx)
            .party
            .live
            .as_ref()
            .is_some_and(|party| party.resumes_by_itself());
        matches!(
            crate::party::user_action(&Command::TogglePause, &self.model, resumes),
            Some(panorama_core::party::Action::Play)
        )
    }

    /// Pause or resume, flashing the new state in the middle of the picture.
    fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        // A friend without control asked for nothing that will happen: the toast says so.
        let denied = self
            .state
            .read(cx)
            .party
            .live
            .as_ref()
            .is_some_and(|party| {
                party.steers_playback() && !party.view.is_host() && !party.view.anyone_controls
            });
        if !denied {
            self.flash = Some((self.toggle_will_play(cx), Instant::now()));
        }
        self.send(Command::TogglePause, cx);
        cx.notify();
    }

    fn send(&self, command: Command, cx: &gpui::App) {
        if self.route_through_party(&command, cx) {
            return;
        }
        if let Some(host) = &self.state.read(cx).playback.host {
            host.send(command);
        }
    }

    fn selection(&self, cx: &Context<Self>) -> Option<PlaybackSelection> {
        current_selection(self.state.read(cx), &self.id, &self.args)
    }

    /// Follow Film's stream delivery while the player is open.
    fn sync_groups(&mut self, cx: &mut Context<Self>) {
        let Some((id, groups)) = self.state.read(cx).sources.streams.clone() else {
            return;
        };
        if Arc::ptr_eq(&groups, &self.groups) {
            return;
        }
        let playing = self
            .state
            .read(cx)
            .playback
            .selection
            .as_ref()
            .filter(|selection| selection.film.id == self.id)
            .map(|selection| &selection.video_id);
        if Some(&id) != playing && id != self.id {
            return;
        }
        let groups = crate::playback::selection::keep_places(&self.groups, groups);
        if *groups == *self.groups {
            return;
        }
        self.send(Command::Groups(groups.clone()), cx);
        self.groups = groups;
        self.report_lookup(cx);
        cx.notify();
    }

    /// Which episode plays and which comes after it.
    fn name_episode(&mut self, episodes: &[panorama_core::addons::Episode], video_id: &str) {
        let playing = episodes.iter().find(|ep| ep.id == video_id);
        self.episode_line = playing.map(up_next::episode_line);
        let today = panorama_core::addons::today();
        self.next = panorama_core::addons::next_after(episodes, video_id, &today).cloned();
    }

    /// A show opened without its episode list learns which episode this is once one arrives.
    fn sync_episodes(&mut self, cx: &mut Context<Self>) {
        if !self.mounted || self.episode_line.is_some() {
            return;
        }
        let state = self.state.read(cx);
        let listed = state
            .playback
            .selection
            .as_ref()
            .filter(|playing| playing.film.id == self.id && !playing.film.episodes.is_empty())
            .map(|playing| (playing.film.episodes.clone(), playing.video_id.clone()));
        let Some((episodes, video_id)) = listed else {
            return;
        };
        self.name_episode(&episodes, &video_id);
        if self.episode_line.is_some() {
            self.sync_media(cx);
            cx.notify();
        }
    }

    /// Gives the playback report how this film's source lookup is going.
    fn report_lookup(&self, cx: &gpui::App) {
        let state = self.state.read(cx);
        let Some(services) = &state.services else {
            return;
        };
        let playing = state
            .playback
            .selection
            .as_ref()
            .filter(|selection| selection.film.id == self.id)
            .map(|selection| (selection.film.kind, &selection.video_id));
        let video = playing.or_else(|| {
            let launch = state
                .playback
                .launch
                .as_ref()
                .filter(|launch| launch.id == self.id);
            launch.map(|launch| (launch.film.kind, &launch.video_id))
        });
        let lookup = video.and_then(|(kind, id)| state.sources.lookups.for_video(kind, id));
        services
            .reports
            .lookup(lookup.map(|lookup| lookup.report()));
    }

    fn handle_event(&mut self, event: HostEvent, cx: &mut Context<Self>) {
        let sample = matches!(
            &event,
            HostEvent::Mpv(
                PlayerEvent::DemuxerCacheState(_)
                    | PlayerEvent::Sound { .. }
                    | PlayerEvent::FrameRate(_)
                    | PlayerEvent::FramesDropped(_)
                    | PlayerEvent::TimePos(Some(_))
            )
        );
        let progress = |model: &PlaybackModel| (model.status, model.seeking(), model.advancing());
        let before = progress(&self.model);
        let source_changed = matches!(
            event,
            HostEvent::Resolving | HostEvent::SourceChanged(_) | HostEvent::Closed
        );
        let link = match &event {
            HostEvent::Link(link) => Some(*link),
            _ => None,
        };
        let changed = match &event {
            HostEvent::SourceChanged(source) => Some(*source),
            _ => None,
        };
        match &event {
            HostEvent::Seeked(_) | HostEvent::Resolving | HostEvent::Closed => {
                self.seek_target = None
            }
            _ => {}
        }
        match &event {
            HostEvent::SourceChanged(_) | HostEvent::Failed(_) | HostEvent::Closed => {
                self.pending_source = None;
            }
            _ => {}
        }
        let tracks = matches!(&event, HostEvent::Mpv(PlayerEvent::TrackList(_)));
        // A subtitle file mpv could not load adds no track: the queue moves on without it.
        let failed = matches!(&event, HostEvent::Mpv(PlayerEvent::SubtitleFailed { .. }));
        let devices = matches!(&event, HostEvent::Mpv(PlayerEvent::AudioDeviceList(_)));
        let decoder_changed = tracks
            || matches!(
                &event,
                HostEvent::Mpv(PlayerEvent::HwdecCurrent(_) | PlayerEvent::PlaybackRestart)
            );
        let drawing_changed = matches!(
            &event,
            HostEvent::Mpv(
                PlayerEvent::VideoOutput(_)
                    | PlayerEvent::FramesDropped(_)
                    | PlayerEvent::PlaybackRestart
            )
        );
        if let HostEvent::File(file) = &event {
            self.match_subtitles(file.clone(), cx);
        }
        let timing = matches!(&event, HostEvent::Timing(..));
        let sound = party::sound_of(&event);
        self.model.apply(event);
        self.sync_reconnect(cx);
        if decoder_changed && let Some(label) = self.model.decoder_label() {
            self.state
                .update(cx, |state, _| state.playback.last_decoder = Some(label));
        }
        if drawing_changed && let Some(renderer) = self.model.renderer.clone() {
            let dropped = self.model.dropped;
            self.state.update(cx, |state, _| {
                state.playback.last_renderer = Some(renderer);
                state.playback.last_dropped = dropped;
            });
        }
        if source_changed {
            self.audio_delay_ms = 0;
            self.audio_restored = false;
            self.health = Health::default();
            self.ui.subs.reset();
            self.ui.delay.forget_corrections();
            self.party.followed = None;
            // mpv drops the old file's external tracks.
            self.subtitles_expected = 0;
        }
        if tracks || timing || source_changed {
            self.sync_subtitles(cx);
        }
        if tracks {
            self.restore_language(cx);
            self.restore_audio(cx);
        }
        if failed {
            self.subtitle_wait = None;
            self.subtitles_expected = self.subtitles_expected.saturating_sub(1);
        }
        if tracks || failed {
            self.send_subtitles(cx);
        }
        if devices {
            self.reconcile_devices(cx);
        }
        if let Some(link) = link {
            let filling = !self.background
                && !self.model.paused
                && self
                    .model
                    .cache_seconds
                    .is_some_and(|s| s + link.held_seconds < 20.);
            if let Some(estimate) = self
                .health
                .capacity(std::time::Instant::now(), link, filling)
            {
                self.state
                    .update(cx, |state, _| state.sources.capacity = Some(estimate));
            }
            self.health.observe(
                link,
                self.model.status == crate::playback::model::Status::Buffering,
                self.model.cache_seconds,
                self.model.rebuffers,
            );
        }
        self.tap_party(changed, cx);
        self.heard(sound, cx);
        self.sync_shell(cx);
        self.sync_media(cx);
        // Anything but a sample of a film that carries on as it was shows at once.
        let steady = before == progress(&self.model)
            && self.model.status == crate::playback::model::Status::Ready
            && !self.model.seeking();
        if sample && steady {
            self.draw_sample(cx);
        } else {
            self.redraw(cx);
        }
    }

    fn look(&self) -> samples::Look {
        let seek = self.measures.ranges[range::RangeId::Seek as usize].get();
        let (played, buffered) = range::fractions(
            self.model.duration,
            self.model.time.unwrap_or(0.0),
            self.model.buffered_until,
        );
        let end = |fraction: f32| (fraction * f32::from(seek.size.width)) as i32;
        samples::Look {
            second: self.model.time.map(|time| time as i64),
            bar: [end(played), end(buffered)],
            controls: self.shown.bottom,
            panel: self.panels.active().is_some(),
        }
    }

    fn redraw(&mut self, cx: &mut Context<Self>) {
        self.samples.drawn(self.look(), Instant::now());
        self.sample_wake = None;
        cx.notify();
    }

    fn draw_sample(&mut self, cx: &mut Context<Self>) {
        match self.samples.redraw(self.look(), Instant::now()) {
            samples::Redraw::No => {}
            samples::Redraw::Now => self.redraw(cx),
            samples::Redraw::In(left) if self.sample_wake.is_none() => {
                self.sample_wake = Some(cx.spawn(async move |player, cx| {
                    cx.background_executor().timer(left).await;
                    let _ = player.update(cx, |player, cx| player.redraw(cx));
                }));
            }
            samples::Redraw::In(_) => {}
        }
    }

    /// Retry from the error screen. A play that never found a source has no playback to
    /// retry, so the addons are asked again and the loader shows while they answer.
    pub(super) fn retry(&mut self, cx: &mut Context<Self>) {
        let failed = self
            .state
            .read(cx)
            .playback
            .launch
            .as_ref()
            .filter(|launch| launch.id == self.id && launch.failed)
            .map(|launch| {
                (
                    launch.film.clone(),
                    launch.video_id.clone(),
                    launch.resume.clone(),
                )
            });
        let Some((film, video_id, resume)) = failed else {
            self.send(Command::Retry, cx);
            return;
        };
        self.state.update(cx, |state, cx| {
            state.sources.lookups.give_up_on(film.kind, &video_id);
            state.launch(film, video_id, resume, Default::default(), cx)
        });
        self.mounted = false;
        self.sourceless = false;
        self.model.apply(HostEvent::Resolving);
        cx.notify();
    }

    /// Starts what this player is to play, once there is something to start. Does nothing while
    /// it plays, so it may be asked at any time.
    fn mount(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An addon answered after the player had said there was nothing to play.
        let found = |player: &Self| {
            let launch = player.state.read(cx).playback.launch.as_ref();
            let choosing =
                launch.is_some_and(|launch| launch.id == player.id && launch.choice.is_some());
            choosing || player.selection(cx).is_some()
        };
        if self.sourceless && found(self) {
            self.sourceless = false;
            self.mounted = false;
            self.groups = self
                .selection(cx)
                .map(|selection| selection.groups)
                .unwrap_or_default();
            self.model.apply(HostEvent::Resolving);
        }
        // A late addon had the host's file, so there is nothing left to choose.
        if self.model.status == crate::playback::model::Status::Error(PlaybackError::ChooseCopy)
            && !self.choosing(cx)
            && let Some(selection) = self.selection(cx)
        {
            self.mounted = false;
            self.groups = selection.groups;
            self.model.apply(HostEvent::Resolving);
        }
        if self.mounted {
            return;
        }
        if let Some(kind) = self.args.party_preview.clone() {
            let mut view = party_view::preview(&kind);
            self.party_ui.figures = kind == "host-details";
            let sound = self.args.party_sound.clone();
            if let Some(sound) = &sound {
                party_view::preview_sound(&mut view, sound);
            }
            let selection = self.selection(cx);
            self.state.update(cx, |state, cx| {
                state.show_party_health(party_view::preview_health(&view), cx);
                view.sync = state.party_sync();
                let guest = !view.is_host();
                let mut party = crate::party::Party::preview(view);
                if kind == "offer"
                    && let Some((info, _)) = crate::party::share::preview()
                {
                    party.preview_shared(info);
                }
                if let Some(selection) = selection.filter(|_| guest) {
                    party_view::preview_copy(&mut party, &selection, kind == "choose");
                    party.preview_matching(sound.as_deref() == Some("by-hand"));
                    if kind == "choose" && state.playback.selection.is_none() {
                        state.playback.launch =
                            Some(crate::playback::launch::Launch::preview_choice(selection));
                    }
                }
                state.party.live = Some(party);
            });
        }
        if let Some(choice) = self
            .state
            .read(cx)
            .playback
            .launch
            .as_ref()
            .filter(|launch| launch.id == self.id)
            .and_then(|launch| launch.choice.as_deref())
        {
            if self.groups != choice.groups {
                self.groups = choice.groups.clone();
            }
            self.model
                .apply(HostEvent::Failed(PlaybackError::ChooseCopy));
            self.mounted = true;
            return;
        }
        let Some(mut selection) = self.selection(cx) else {
            let launch = self.state.read(cx).playback.launch.as_ref();
            match launch
                .filter(|launch| launch.id == self.id)
                .map(|l| l.failed)
            {
                // Still looking up sources: the loader holds until a source is picked.
                Some(false) => return,
                Some(true) => {
                    self.sourceless = true;
                    self.model.apply(HostEvent::Failed(PlaybackError::NoSource));
                    // Nothing reaches the host, so this is the only record of the play.
                    self.report_lookup(cx);
                    if let Some(services) = &self.state.read(cx).services {
                        let reports = &services.reports;
                        reports
                            .begin(Kind::Film, false)
                            .failed(PlaybackError::NoSource);
                    }
                }
                None => self
                    .model
                    .apply(HostEvent::Failed(PlaybackError::SourceUnavailable)),
            }
            self.mounted = true;
            return;
        };
        if !self.args.fixtures && self.look_again_for_party(&selection, cx) {
            return;
        }
        self.mounted = true;
        self.opened = true;
        if !std::mem::replace(&mut self.trims_artwork, true) {
            let images = self.state.read(cx).images.clone();
            images.update(cx, |images, cx| images.started(cx));
        }
        // The host plays by this list, so the player's rows must point into the same one.
        self.groups = selection.groups.clone();
        self.model.rename(&selection.film.name);
        self.name_episode(&selection.film.episodes, &selection.video_id);
        self.report_lookup(cx);
        // Files already found go through the same queue as late ones, after Start.
        let early = std::mem::take(&mut selection.subtitles);
        self.load_prefs(cx);
        let fixture = if self.args.play_file.is_none()
            && self.args.play_url.is_none()
            && !self.args.play_torrent
            && self.args.fixtures
        {
            Some(
                self.args
                    .player_state
                    .unwrap_or(crate::playback::fake::FixtureState::Ready),
            )
        } else {
            None
        };
        let file = self.args.play_file.clone();
        let receiver = self.state.update(cx, |state, _| {
            if state.playback.host.is_none()
                && let Some(services) = state.services.clone()
            {
                state.playback.host = Some(PlaybackHost::new(services, fixture, file));
            }
            state.playback.host.as_mut().and_then(PlaybackHost::events)
        });
        if !self.use_internal
            && !self.args.fixtures
            && self.state.read(cx).active_party().is_none()
            && self
                .state
                .read(cx)
                .services
                .as_ref()
                .is_some_and(|s| s.device.get().vlc)
            && receiver.is_some()
        {
            use crate::playback::external::Status;
            let (sender, mut updates) = futures::channel::mpsc::unbounded();
            self.external = Some(Status::Opening);
            self.send(Command::External(Box::new(selection), sender), cx);
            self.events = Some(cx.spawn_in(window, async move |entity, cx| {
                while let Some(status) = updates.next().await {
                    if entity
                        .update_in(cx, |player, window, cx| {
                            if status == Status::Finished {
                                player.close(window, cx);
                            } else {
                                player.external = Some(status);
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
            return;
        }
        self.open_media(window, cx);
        if let Some(mut receiver) = receiver {
            self.events = Some(cx.spawn(async move |entity, cx| {
                while let Some(event) = receiver.next().await {
                    if entity
                        .update(cx, |player, cx| player.handle_event(event, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        // Real addons can match subtitles to the file once it plays; fixtures have none.
        // A file shared in a party is asked about nowhere: its name stays in the party.
        self.match_hold = !self.args.fixtures
            && !crate::party::share::is_shared(&self.id)
            && self
                .state
                .read(cx)
                .services
                .as_ref()
                .is_some_and(|services| services.addons.is_some());
        if let Some(mut lookup) = selection.late_subtitles.clone() {
            self.late_subtitles = Some(cx.spawn(async move |entity, cx| {
                while let Some(batch) = lookup.await {
                    lookup = batch.rest;
                    let _ = entity.update(cx, |player, cx| player.queue_subtitles(batch.files, cx));
                }
                let _ = entity.update(cx, |player, cx| {
                    player.late_subtitles = None;
                    player.send_subtitles(cx);
                    // A lookup that found nothing adds no track, so no event tells the party.
                    player.tap_party(None, cx);
                });
            }));
        }
        #[cfg(any(windows, target_os = "macos"))]
        match panorama_mpv::VideoSurface::from_window(window) {
            Ok(surface) => {
                let raw = surface.raw_window();
                self.surface = Some(surface);
                self.sync_surface(window, cx);
                self.guard_fallbacks(true, cx);
                self.send(
                    Command::Start {
                        window: raw,
                        selection: Box::new(selection),
                    },
                    cx,
                );
            }
            Err(_) => self.model.apply(HostEvent::Failed(PlaybackError::Unknown)),
        }
        self.queue_subtitles(early, cx);
        #[cfg(not(any(windows, target_os = "macos")))]
        self.model.apply(HostEvent::Failed(PlaybackError::Runtime(
            crate::playback::runtime::RuntimeProblem::Unsupported,
        )));
        self.background = !window.is_window_active();
        // Another app in front doesn't mean nobody watches, so only a hidden window downloads
        // less.
        let hidden = !window.visibility().is_visible();
        self.send(Command::Background(hidden), cx);
        self.visibility = Some(cx.observe_window_visibility(
            window,
            |player, visibility, window, cx| {
                player.send(Command::Background(!visibility.is_visible()), cx);
                // An occluded window also becomes hidden when switching to another app.
                if !visibility.is_visible()
                    && player.controls.pause_on_minimize(
                        player.state.read(cx).active_party().is_some(),
                        player.model.paused,
                    )
                    && crate::window_controls::minimized(window)
                {
                    player.send(Command::SetPaused(true), cx);
                }
            },
        ));
        self.activation = Some(cx.observe_window_activation(window, |player, window, cx| {
            player.background = !window.is_window_active();
            player.tap_party(None, cx);
            cx.notify();
        }));
        self.bounds = Some(cx.observe_window_bounds(window, |player, window, cx| {
            player.sync_surface(window, cx);
            cx.notify();
        }));
        self.blur = Some(
            cx.on_blur(&self.focus.seek.clone(), window, |player, _, cx| {
                player.commit_scrub(cx);
            }),
        );
        self.edit_blur = Some(cx.on_blur(
            &self.focus.edit.clone(),
            window,
            |player, window, cx| player.commit_edit(window, cx),
        ));
    }

    /// Where the video starts: below the caption band on Windows and Linux, at the top on macOS
    /// and in fullscreen. Chrome pinned to the top is measured from here.
    pub(super) fn video_top(&self, window: &Window) -> f32 {
        crate::playback::surface::top_inset(
            f32::from(window.viewport_size().height),
            self.fullscreen,
        )
    }

    fn sync_surface(&mut self, window: &Window, cx: &mut gpui::App) {
        self.fullscreen = window.is_fullscreen();
        self.sync_shell(cx);
        #[cfg(any(windows, target_os = "macos"))]
        let rect = physical_rect(
            f32::from(window.viewport_size().width),
            f32::from(window.viewport_size().height),
            window.scale_factor(),
            self.fullscreen,
        );
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(surface) = &self.surface {
            // On macOS this also refreshes the display's refresh rate and HDR headroom,
            // which change when the window moves to another screen at the same size.
            // `rect` is what this surface was given: the player renders while its sources are
            // looked up, before the surface exists, and a new surface starts at 1×1.
            if (self.rect != Some(rect) || cfg!(target_os = "macos"))
                && surface
                    .set_bounds(panorama_mpv::PhysicalRect {
                        x: rect.x,
                        y: rect.y,
                        width: rect.width,
                        height: rect.height,
                    })
                    .is_ok()
            {
                self.rect = Some(rect);
            }
            let visible = self.model.surface_visible();
            if visible != self.surface_shown {
                if visible {
                    surface.show();
                } else {
                    surface.hide();
                }
                self.surface_shown = visible;
            }
        }
        self.awake.set(
            matches!(
                self.model.status,
                crate::playback::model::Status::Ready | crate::playback::model::Status::Buffering
            ) && !self.model.paused,
        );
    }

    fn sync_shell(&self, cx: &mut gpui::App) {
        self.state.update(cx, |state, cx| {
            if crate::playback::shell::ShellPlayerState::update(
                &mut state.playback.shell,
                &self.model,
                self.ui_settled,
                self.fullscreen,
            ) {
                cx.notify();
            }
        });
    }

    /// Marks when the connection dropped, and wakes the player once it has stayed down long
    /// enough to offer another source.
    fn sync_reconnect(&mut self, cx: &mut Context<Self>) {
        match (self.model.reconnecting, &self.reconnect) {
            (true, None) => {
                let wake = cx.spawn(async move |player, cx| {
                    cx.background_executor()
                        .timer(overlays::OFFER_ANOTHER_AFTER)
                        .await;
                    let _ = player.update(cx, |_, cx| cx.notify());
                });
                self.reconnect = Some((Instant::now(), wake));
            }
            (false, Some(_)) => self.reconnect = None,
            _ => {}
        }
    }

    /// Leaving the player closes the film for the whole party, unless it was only loading
    /// under the host's lobby: friends keep the pick loaded for when the lobby opens again.
    fn unmount(&mut self, cx: &mut gpui::App) {
        let preloading = self.holds_lobby_pick(cx);
        self.release(cx);
        let opened = std::mem::take(&mut self.opened) && !preloading;
        let (position, duration) = (self.model.time.unwrap_or(0.0), self.model.duration);
        let id = self.id.clone();
        self.state.update(cx, |state, _| {
            if opened {
                state.party_closed_film(&id);
            }
            // A friend who leaves before a source opened is away too.
            state.party_left_film(&id, position, duration);
        });
    }

    /// Closes what plays.
    fn release(&mut self, cx: &mut gpui::App) {
        // Leaving while the sources are still being looked up stops the lookup.
        let id = self.id.clone();
        self.state.update(cx, |state, _| {
            state.sources.preload = None;
            if state
                .playback
                .launch
                .as_ref()
                .is_some_and(|launch| launch.id == id)
            {
                state.playback.launch = None;
                state.sources.lookups.release();
            }
        });
        if std::mem::take(&mut self.trims_artwork) {
            let images = self.state.read(cx).images.clone();
            images.update(cx, |images, cx| images.stopped(cx));
        }
        self.online = Default::default();
        if !self.mounted {
            return;
        }
        self.flush_prefs(cx);
        self.ui.edit = None;
        self.ui.select = None;
        self.ui.color_open = false;
        self.send(Command::Stop, cx);
        self.close_media();
        self.awake.set(false);
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(surface) = self.surface.take() {
            surface.hide();
        }
        self.external = None;
        self.events = None;
        self.sample_wake = None;
        self.chrome_wake = None;
        self.clock_wake = None;
        self.bounds = None;
        self.activation = None;
        self.visibility = None;
        self.blur = None;
        self.edit_blur = None;
        self.rect = None;
        self.mounted = false;
        self.surface_shown = false;
    }

    pub(super) fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asked = self
            .shell
            .update(cx, |shell, cx| shell.ask_before_closing_film(window, cx))
            .unwrap_or(false);
        if asked {
            return;
        }
        self.unmount(cx);
        if window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        let id = self.id.clone();
        let _ = self
            .shell
            .update(cx, |shell, cx| shell.back_to_film(id, window, cx));
    }

    pub fn toggle_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.toggle_fullscreen();
        self.chrome.activity(Instant::now());
        self.sync_surface(window, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sources_cache_is_invalidated_by_a_new_list_or_a_new_current_source() {
        let groups = Arc::new(Vec::new());
        let source = SourceRef::default();
        let cache = SourcesCache {
            groups: groups.clone(),
            current: source,
            guest: None,
            content: Rc::new(content::sources(&[], source)),
        };
        assert!(cache.fresh(&groups, source, &None));
        assert!(cache.fresh(&groups.clone(), source, &None));
        // An equal but distinct list is a different allocation.
        assert!(!cache.fresh(&Arc::new(Vec::new()), source, &None));
        let other = SourceRef {
            group: 1,
            stream: 0,
        };
        assert!(!cache.fresh(&groups, other, &None));
    }
}
