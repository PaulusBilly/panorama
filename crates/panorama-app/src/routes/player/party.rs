//! The player's side of a watch party: it reports itself, announces what the host plays,
//! tells a member whether it found the host's release, and routes the user's play, pause and
//! seek through the party.
use super::*;
use crate::{
    party::{
        PartySync,
        copies::{self, GuestCopy},
        follow::{self, Followed},
        member_state, user_action,
    },
    playback::model::Status,
};
use panorama_core::{
    addons::StreamState,
    party::{
        Compatibility, MemberState, PartyMedia, PartyRelease, ReleaseMetadata, SoundBatch,
        SoundFrame, SourceHealth, TrackChoice, TrackKey,
    },
};
use std::time::Duration;

/// While playing, the party hears the position this often, so drift correction stays fine.
const REPORT_EVERY: Duration = Duration::from_millis(250);
/// How often the party hears how the source keeps up while nothing about it changes.
const HEALTH_EVERY: Duration = Duration::from_secs(1);
/// A retry this recent still explains why the source falls short.
const RETRY_WITHIN: Duration = Duration::from_secs(20);
/// The longest a ready player waits for addon subtitle files before the party may start: a
/// dead addon's file never arrives. Files later than this are added during playback.
const SUBTITLE_WAIT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct PartyTap {
    reported: Option<(MemberState, f64, Instant)>,
    /// How the source kept up when the party last heard, and when that was.
    told_health: Option<(SourceHealth, Instant)>,
    /// The player was opening a file; the next ready frame is a reopen.
    opening: bool,
    /// Whether the playback host was last told to listen.
    listening: Option<bool>,
    /// Whether it was last told that others watch along.
    in_party: Option<bool>,
    /// Host: the tracks the party last heard.
    announced: Option<TrackChoice>,
    /// Member: the host's choice being followed.
    pub(super) followed: Option<Followed>,
    /// When the opened file was first ready while its subtitle files still loaded.
    subtitles_since: Option<Instant>,
    /// Reports again once [`SUBTITLE_WAIT`] runs out.
    subtitles_wake: Option<Task<()>>,
    /// The opened file no longer waits for its subtitle files.
    subtitles_ready: bool,
}

impl Player {
    /// After the model took `event`.
    pub(super) fn tap_party(&mut self, changed: Option<SourceRef>, cx: &mut Context<Self>) {
        self.sync_listening(cx);
        let Some((host, steering, media)) = self.state.read(cx).party.live.as_ref().map(|party| {
            (
                party.view.is_host(),
                party.view.ended().is_none(),
                party.media().cloned(),
            )
        }) else {
            self.party = PartyTap {
                listening: self.party.listening,
                in_party: self.party.in_party,
                ..PartyTap::default()
            };
            return;
        };
        // With no copy chosen there is nothing playing to report; the party hears that already.
        if !steering || self.choosing(cx) {
            return;
        }
        let opened =
            self.party.opening && matches!(self.model.status, Status::Ready | Status::Buffering);
        if matches!(self.model.status, Status::Preparing(_)) {
            self.party.subtitles_since = None;
            self.party.subtitles_wake = None;
            self.party.subtitles_ready = false;
        }
        self.party.opening = matches!(self.model.status, Status::Preparing(_))
            || (self.party.opening && !opened && !matches!(self.model.status, Status::Error(_)));
        if host {
            if changed.is_some() {
                // Under the lobby, the copy waits paused for Start.
                if self.preloading(cx) {
                    self.send_direct(Command::SetPaused(true), cx);
                }
                // A new copy is reported afresh: the party forgets everyone's state on a load.
                self.party.reported = None;
            }
            if changed.is_some() || (media.is_none() && self.model.has_reached_playable) {
                self.announce(cx);
            }
            self.announce_tracks(cx);
        } else {
            if let (Some(source), Some(_)) = (changed, &media) {
                // Everyone opens paused; the party's timeline starts them.
                self.send_direct(Command::SetPaused(true), cx);
                let mine = copies::describe(&self.groups, source);
                let release = copies::release_group(&self.groups, source);
                self.state
                    .update(cx, |state, cx| state.party_playing(mine, release, cx));
            }
            if opened {
                self.state.read(cx).party_reopened();
            }
            let failed = matches!(self.model.status, Status::Error(_) | Status::NoPeers);
            let id = self.id.clone();
            self.state.update(cx, |state, cx| {
                // The source lookup's reason when it found nothing; a source that was found
                // but won't play has none, and reads as its copy failing.
                let trouble = (state.playback.launch.as_ref())
                    .filter(|launch| launch.id == id && launch.failed)
                    .and_then(|launch| launch.problem.clone());
                state.set_party_source_failed(failed, trouble, cx)
            });
            self.follow_host_tracks(cx);
        }
        self.report(host, cx);
        self.tell_health(cx);
    }

    /// Tells the party how this player's source keeps up.
    fn tell_health(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let retry = (state.services.as_ref())
            .and_then(|services| services.reports.recent_retry(RETRY_WITHIN));
        let health = self.health.for_party(
            self.model.cache_seconds,
            self.model.status == Status::Buffering,
            self.model.reconnecting,
            retry,
        );
        let now = Instant::now();
        if self
            .party
            .told_health
            .is_none_or(|(told, at)| told != health || now.duration_since(at) >= HEALTH_EVERY)
        {
            state.party_health(health);
            if let Some(ahead) = self.model.cache_seconds {
                state.party_loaded(ahead);
            }
            self.party.told_health = Some((health, now));
        }
    }

    /// Has the player listen to itself only while the party uses what it hears, and know whether
    /// others wait when it stalls.
    pub(super) fn sync_listening(&mut self, cx: &gpui::App) {
        let state = self.state.read(cx);
        let wanted = state.party.live.as_ref().is_some_and(|p| p.needs_sound());
        if state.playback.host.is_some() && self.party.listening != Some(wanted) {
            self.party.listening = Some(wanted);
            self.send_direct(Command::Listen(wanted), cx);
        }
        let state = self.state.read(cx);
        let watching = state.active_party().is_some();
        if state.playback.host.is_some() && self.party.in_party != Some(watching) {
            self.party.in_party = Some(watching);
            self.send_direct(Command::InParty(watching), cx);
        }
    }

    /// Passes on what the player just heard itself play.
    pub(super) fn heard(&self, sound: Option<SoundBatch>, cx: &gpui::App) {
        if let Some(sound) = sound {
            self.state.read(cx).party_heard(sound);
        }
    }

    /// Host: tell the party which audio and subtitle tracks are on, whenever they change. The
    /// player's track list is the source: mpv sends it again each time a selection moves.
    fn announce_tracks(&mut self, cx: &mut Context<Self>) {
        if self
            .state
            .read(cx)
            .party
            .live
            .as_ref()
            .is_none_or(|party| party.media().is_none())
        {
            return;
        }
        let Some(choice) =
            follow::choice_of(&self.model.shown_audio(), &self.model.shown_subtitles())
        else {
            return;
        };
        let choice = choice.bounded();
        if self.party.announced.as_ref() == Some(&choice) {
            return;
        }
        self.party.announced = Some(choice.clone());
        self.state.read(cx).party_tracks(choice);
    }

    /// Member: put the audio and subtitles on the host's choice, for the kinds sync follows.
    /// A host track nothing here matches leaves the member's own pick, and is tried again when
    /// the track list grows, because an addon's subtitles arrive after the file's.
    pub(super) fn follow_host_tracks(&mut self, cx: &mut Context<Self>) {
        let Some((choice, sync)) = self.host_tracks(cx) else {
            self.party.followed = None;
            return;
        };
        if !self.ui.loaded {
            return;
        }
        let mut followed = match self.party.followed.take() {
            Some(followed) if followed.is(&choice, sync) => followed,
            _ => Followed::new(choice, sync),
        };
        let plan = followed.step(&self.model.shown_audio(), &self.model.shown_subtitles());
        if let Some(id) = plan.audio {
            self.choose_audio(id, cx);
        }
        if let Some(id) = plan.subtitle {
            self.follow_subtitle(id, cx);
        }
        self.party.followed = Some(followed);
        // The host may show a language nobody here asked for.
        self.send_subtitles(cx);
    }

    /// Member: the subtitle the host shows, when sync follows it.
    pub(super) fn host_subtitle(&self, cx: &Context<Self>) -> Option<TrackKey> {
        let (choice, sync) = self.host_tracks(cx)?;
        choice.subtitle.filter(|_| sync.subtitles)
    }

    /// Member: the host's announced tracks and this install's sync setting.
    fn host_tracks(&self, cx: &Context<Self>) -> Option<(TrackChoice, PartySync)> {
        let party = self.state.read(cx).party.live.as_ref()?;
        if party.view.is_host() || party.view.ended().is_some() {
            return None;
        }
        Some((party.host_tracks()?.clone(), party.view.sync))
    }

    /// Member: the host's subtitle choice governs, so the viewer's remembered language must
    /// not turn a track on. Without this, a host with subtitles off settles the follow before
    /// an addon's file arrives, and the remembered language then switches that file on.
    pub(super) fn follows_host_subtitles(&self, cx: &Context<Self>) -> bool {
        self.host_tracks(cx).is_some_and(|(_, sync)| sync.subtitles)
    }

    /// Member: the host's audio choice governs, for the reason above.
    pub(super) fn follows_host_audio(&self, cx: &Context<Self>) -> bool {
        self.host_tracks(cx).is_some_and(|(_, sync)| sync.audio)
    }

    fn report(&mut self, host: bool, cx: &mut Context<Self>) {
        let Some((state, position, duration)) = member_state(&self.model) else {
            return;
        };
        let state = self.hold_for_subtitles(state, cx);
        // Behind another window, a friend's loading holds nobody; the party says why.
        if !host {
            self.state.read(cx).party_background(self.background);
        }
        let now = Instant::now();
        let due = self.party.reported.is_none_or(|(last, at_position, at)| {
            last != state
                || (state == MemberState::Playing && now.duration_since(at) >= REPORT_EVERY)
                // A seek can land without the state changing; the party waits on where.
                || (state != MemberState::Playing && (position - at_position).abs() > 1.0)
        });
        if due {
            if state != MemberState::Playing {
                crate::party::trace(|| {
                    format!(
                        "player state={state:?} pos={position:.3} paused={} seeking={} cache={:?} status={:?}",
                        self.model.paused,
                        self.model.seeking(),
                        self.model.cache_seconds,
                        self.model.status
                    )
                });
            }
            self.party.reported = Some((state, position, now));
            self.state.read(cx).party_report(state, position, duration);
        }
    }

    /// A player ready to start still reports loading while its addon subtitle files arrive, so
    /// nobody starts without the track they will show. Only the start waits, at most
    /// [`SUBTITLE_WAIT`].
    fn hold_for_subtitles(&mut self, state: MemberState, cx: &mut Context<Self>) -> MemberState {
        if state != MemberState::Paused || self.party.subtitles_ready {
            return state;
        }
        let since = *self.party.subtitles_since.get_or_insert_with(Instant::now);
        if !self.subtitles_loading(cx) || since.elapsed() >= SUBTITLE_WAIT {
            crate::party::trace(|| format!("subtitles ready after {:?}", since.elapsed()));
            self.party.subtitles_ready = true;
            self.party.subtitles_wake = None;
            return state;
        }
        if self.party.subtitles_wake.is_none() {
            let left = SUBTITLE_WAIT.saturating_sub(since.elapsed());
            self.party.subtitles_wake = Some(cx.spawn(async move |entity, cx| {
                cx.background_executor().timer(left).await;
                let _ = entity.update(cx, |player, cx| player.tap_party(None, cx));
            }));
        }
        MemberState::Loading
    }

    fn announce(&mut self, cx: &mut Context<Self>) {
        let Some(selection) = self.selection(cx) else {
            return;
        };
        let announced = self
            .state
            .read(cx)
            .party
            .live
            .as_ref()
            .filter(|party| party.lobby_selection().is_none())
            .and_then(|party| party.media());
        let source = self.model.source;
        let release = [self.groups.as_slice(), selection.groups.as_slice()]
            .into_iter()
            .find_map(|groups| {
                let group = groups.get(source.group)?;
                let StreamState::Ready(streams) = &group.state else {
                    return None;
                };
                Some((PartyRelease::of(group, streams.get(source.stream)?), groups))
            });
        let Some((release, groups)) = release else {
            return;
        };
        let state = self.state.read(cx);
        let link = state.host_link(groups, source);
        let party = state.party.live.as_ref();
        let shared = party.and_then(|party| party.shares(&selection.film.id));
        let media = PartyMedia {
            film_id: selection.film.id.clone(),
            kind: selection.film.kind,
            video_id: selection.video_id.clone(),
            title: self.model.title.chars().take(200).collect(),
            release,
            shared,
        };
        if announced == Some(&media) {
            return;
        }
        let at = self.model.time.unwrap_or(selection.start.seconds());
        // Under the lobby only what loads changes; the host's Start still starts the party.
        let preloading = self.preloading(cx);
        self.state.update(cx, |state, _| {
            if preloading {
                state.party_media(media, at, link);
            } else {
                state.party_media_playing(media, at, link);
            }
        });
        self.party.announced = None;
        // The party forgets everyone's state on a load, so the next report must go out.
        self.party.reported = None;
    }

    /// Host: this player loads the party's pick under the open lobby, before Start.
    fn preloading(&self, cx: &gpui::App) -> bool {
        self.holds_lobby_pick(cx)
            && (self.state.read(cx).party.live.as_ref())
                .is_some_and(|p| p.lobby_selection().is_none())
    }

    /// Host: this player is on the party's pick while the party waits in the lobby, the
    /// lobby shown or hidden.
    pub(super) fn holds_lobby_pick(&self, cx: &gpui::App) -> bool {
        let state = self.state.read(cx);
        let playing = state
            .playback
            .selection
            .as_ref()
            .filter(|playing| playing.film.id == self.id);
        playing
            .zip(state.party.live.as_ref())
            .is_some_and(|(playing, party)| party.in_lobby_with(&self.id, &playing.video_id))
    }

    /// Member: what the host plays, when this player is on the same film or episode.
    fn guest_media(&self, cx: &gpui::App) -> Option<PartyMedia> {
        let state = self.state.read(cx);
        let video_id = match &state.playback.selection {
            Some(playing) if playing.film.id == self.id => &playing.video_id,
            _ => state
                .playback
                .launch
                .as_ref()
                .filter(|launch| launch.id == self.id)
                .map(|launch| &launch.video_id)
                .or(state.active_party()?.media().map(|media| &media.video_id))?,
        };
        state.guest_media(&self.id, video_id).cloned()
    }

    /// Member: this person has yet to choose a copy of the party's film.
    pub(super) fn choosing(&self, cx: &gpui::App) -> bool {
        self.state
            .read(cx)
            .playback
            .launch
            .as_ref()
            .is_some_and(|launch| launch.id == self.id && launch.choice.is_some())
    }

    /// Member: the copy agreed for what the host plays.
    pub(super) fn guest_copy<'a>(&self, cx: &'a gpui::App) -> Option<&'a GuestCopy> {
        self.state.read(cx).active_party()?.copy()
    }

    /// Member: what the Sources page judges copies against.
    pub(super) fn guest_view(&self, cx: &gpui::App) -> Option<super::content::Guest> {
        let media = self.guest_media(cx)?;
        Some(super::content::Guest {
            host: (&media.release).into(),
            confirm: self
                .party_ui
                .ask
                .as_ref()
                .filter(|(source, asked, copy)| {
                    *asked == media
                        && copies::describe(&self.groups, *source).as_ref() == Some(copy)
                })
                .map(|(source, ..)| *source),
        })
    }

    /// Keeps the playback host from moving a guest to anything but the host's own file.
    pub(super) fn guard_fallbacks(&mut self, starting: bool, cx: &gpui::App) {
        let host = self.guest_media(cx).map(|media| media.release);
        if starting || host != self.guarded {
            self.guarded.clone_from(&host);
            self.send_direct(Command::Party(host), cx);
        }
    }

    /// Member: `selection` was picked without the party in mind, from the film page or before
    /// the host switched, so look for a copy this person may play instead. `true` when it was.
    pub(super) fn look_again_for_party(
        &mut self,
        selection: &PlaybackSelection,
        cx: &mut Context<Self>,
    ) -> bool {
        let state = self.state.read(cx);
        if state
            .guest_media(&selection.film.id, &selection.video_id)
            .is_none()
        {
            return false;
        }
        let allowed = copies::describe(&selection.groups, selection.source)
            .zip(state.active_party())
            .is_some_and(|(mine, party)| party.may_play(&mine));
        if allowed {
            return false;
        }
        let (film, video_id) = (selection.film.clone(), selection.video_id.clone());
        self.state.update(cx, |state, cx| {
            state.launch(film, video_id, None, Default::default(), cx)
        });
        self.model.apply(HostEvent::Resolving);
        true
    }

    /// Member: a row of the Sources page. The host's file and the copy already agreed to play
    /// at once, another cut never does, and anything between asks first.
    pub(super) fn choose_copy(
        &mut self,
        source: SourceRef,
        guest: &super::content::Guest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let choosing = self.choosing(cx);
        let Some(mine) = copies::describe(&self.groups, source) else {
            return;
        };
        let playing = !choosing && source == self.model.source;
        if !playing && self.pending_source != Some(source) {
            let agreed = guest.confirm == Some(source)
                || self.guest_copy(cx).is_some_and(|copy| copy.mine == mine);
            match mine.against(&guest.host) {
                found if found.blocked() => return,
                Compatibility::Exact => {}
                _ if agreed => {}
                _ => {
                    self.party_ui.ask = self.guest_media(cx).map(|media| (source, media, mine));
                    self.show_ask(cx);
                    cx.notify();
                    return;
                }
            }
            self.play_copy(source, mine, choosing, window, cx);
        }
        if let Some(change) = self.panels.close() {
            self.apply_change(change, window, cx);
        }
    }

    fn play_copy(
        &mut self,
        source: SourceRef,
        mine: ReleaseMetadata,
        choosing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let groups = self.groups.clone();
        self.state.update(cx, |state, cx| {
            state.party_accept(mine, cx);
            let choice = state
                .playback
                .launch
                .as_mut()
                .and_then(|launch| launch.choice.take());
            if let Some(choice) = choice {
                state.playback.selection = Some(*choice);
            }
            // Opening this player again plays the copy chosen here.
            if let Some(playing) = state.playback.selection.as_mut() {
                playing.groups = groups.clone();
                playing.source = source;
            }
        });
        if choosing {
            self.mounted = false;
            self.model.apply(HostEvent::Resolving);
            cx.notify();
            self.back_to_lobby(window, cx);
        } else {
            self.pending_source = Some(source);
            self.send(Command::SwitchSource(source), cx);
        }
    }

    /// Member: with a copy opening, wait with the others until the host starts.
    fn back_to_lobby(&self, window: &mut Window, cx: &mut Context<Self>) {
        let waiting = self
            .state
            .read(cx)
            .active_party()
            .is_some_and(|party| party.view.gate == Some(panorama_core::party::Gate::Lobby));
        if !waiting || self.args.fixtures {
            return;
        }
        let shell = self.shell.clone();
        window.defer(cx, move |window, cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.open_party_lobby_as_member(window, cx);
            });
        });
    }

    /// The user's play, pause or seek, when a party decides it. `true` when the party took it.
    pub(super) fn route_through_party(&self, command: &Command, cx: &gpui::App) -> bool {
        let state = self.state.read(cx);
        let Some(party) = state
            .party
            .live
            .as_ref()
            .filter(|party| party.steers_playback())
        else {
            return false;
        };
        let Some(action) = user_action(command, &self.model, party.resumes_by_itself()) else {
            return false;
        };
        state.party_action(action);
        true
    }

    /// Straight to the playback host, never through the party.
    fn send_direct(&self, command: Command, cx: &gpui::App) {
        if let Some(host) = &self.state.read(cx).playback.host {
            host.send(command);
        }
    }

    /// A party member never rolls into the next episode on its own.
    pub(super) fn up_next_allowed(&self, cx: &gpui::App) -> bool {
        crate::party::up_next_allowed(
            self.state
                .read(cx)
                .party
                .live
                .as_ref()
                .map(|party| &party.view),
        )
    }
}

/// `event` as the party takes it, when it is sound.
pub(super) fn sound_of(event: &HostEvent) -> Option<SoundBatch> {
    let HostEvent::Mpv(PlayerEvent::Sound { restarted, levels }) = event else {
        return None;
    };
    Some(SoundBatch {
        restarted: *restarted,
        frames: levels
            .iter()
            .map(|level| SoundFrame {
                at: level.at,
                bands: level.bands,
            })
            .collect(),
    })
}
