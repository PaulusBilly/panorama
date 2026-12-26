//! The watch party lobby: who is in, what plays, and the host's Start, shown over the app
//! before the party's film opens.
pub(crate) mod source_rows;
mod view;

use crate::{
    app::AppShell,
    app_state::AppState,
    party::{PartyView, RosterRow},
    playback::selection::{PlaybackSelection, SourceRef},
    theme::motion::*,
    transition::Tween,
};
use gpui::{Context, Entity, FocusHandle, ScrollHandle, Subscription, WeakEntity, Window};
use panorama_core::{
    addons::{FilmDetails, StreamState},
    party::{ConnId, Gate, MemberState, PartyMedia, PartyRelease, media::SharedInfo},
};
use std::{sync::Arc, time::Instant};

gpui::actions!(panorama_lobby, [NextControl, PreviousControl, CloseLobby]);

/// Whose lobby this is. The host's carries what Start watching plays.
pub enum Side {
    Host(Box<PlaybackSelection>),
    HostIdle,
    Member,
}

/// What the user asked of the lobby.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    Escape,
    StartWatching,
    StartAnyway,
    /// Host: back to browsing for another film, keeping the party.
    PickAnotherFilm,
    /// Leave the party, or as the host, end it for everyone.
    LeaveParty,
    /// Member: the host started the party.
    HostStarted,
    /// Member: choose which copy to play, in the player under the lobby.
    ChooseCopy,
}

/// `S2, E5 • Title` for an episode, or its number alone where only the id is known.
fn episode_name(film: Option<&FilmDetails>, film_id: &str, video_id: &str) -> Option<String> {
    if video_id == film_id {
        return None;
    }
    let episodes = film.map_or(&[][..], |film| &film.episodes);
    match episodes.iter().find(|episode| episode.id == video_id) {
        Some(episode) => Some(crate::routes::player::up_next::episode_line(episode)),
        None => crate::playback::source::numbered_id(video_id)
            .map(|(season, number)| crate::film_display::episode_code(season, number)),
    }
}

/// How the lobby closed, decided once.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Exit {
    Hide,
    /// Host: the party leaves the lobby and the player opens.
    Start,
    /// Leave the party, or as the host, end it for everyone.
    Leave,
    /// Host: the lobby closes and the party waits, with friends told a film is being chosen.
    Browse,
    /// Member: the party began, so the player under the lobby shows.
    Started,
    /// Member: the player under the lobby shows its sources.
    Choose,
}

/// Who the host would wait for, in roster order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Readiness {
    pub waiting: Vec<String>,
    /// Those waited for whose player can't play the source: only Change or Start anyway helps.
    pub failed: Vec<String>,
    pub friends: usize,
}

impl Readiness {
    pub fn of(roster: &[RosterRow]) -> Self {
        let friends = roster.iter().filter(|row| !row.member.is_host);
        Self {
            friends: friends.clone().count(),
            waiting: friends
                .clone()
                .filter(|row| {
                    !is_ready(row.member.state)
                        && !matches!(row.member.state, MemberState::Away | MemberState::Joining)
                })
                .map(|row| row.member.name.clone())
                .collect(),
            failed: friends
                .filter(|row| row.member.state == MemberState::Failed)
                .map(|row| row.member.name.clone())
                .collect(),
        }
    }

    /// Start watching: someone joined, and every friend who did has the film ready.
    pub fn can_start(&self) -> bool {
        self.friends > 0 && self.waiting.is_empty()
    }

    /// Start anyway: offered while someone is still getting there.
    pub fn offers_start_anyway(&self) -> bool {
        !self.waiting.is_empty()
    }
}

/// A member is ready once its player holds the film, paused or not.
pub fn is_ready(state: MemberState) -> bool {
    matches!(
        state,
        MemberState::Ready | MemberState::Paused | MemberState::Playing
    )
}

/// Member: the party left the lobby and the host's film is open, so the friend's shows. While
/// the host's player is still opening it, the friend waits here rather than on a paused frame.
pub fn host_started(view: &PartyView) -> bool {
    view.link == crate::party::Link::Live && view.gate.is_some_and(|gate| gate != Gate::Lobby)
        // Only a listed host counts: a friend joining mid-start hears the state first.
        && view.roster.iter().any(|row| {
            row.member.is_host
                && !matches!(
                    row.member.state,
                    MemberState::Loading | MemberState::Buffering
                )
        })
}

/// What `command` does from this side, given who is ready. `None` leaves the lobby open.
pub fn decide(host: bool, readiness: &Readiness, command: Command) -> Option<Exit> {
    match command {
        // Closing only hides the lobby: the party and its invite link stay until End party.
        Command::Escape if host => Some(Exit::Hide),
        Command::Escape => None,
        Command::LeaveParty => Some(Exit::Leave),
        Command::PickAnotherFilm if host => Some(Exit::Browse),
        Command::StartWatching if host && readiness.can_start() => Some(Exit::Start),
        Command::StartAnyway if host && readiness.offers_start_anyway() => Some(Exit::Start),
        Command::HostStarted if !host => Some(Exit::Started),
        Command::ChooseCopy if !host => Some(Exit::Choose),
        _ => None,
    }
}

/// The party lobby dialog, presented over the shell like the sign-in form.
pub struct PartyLobby {
    shell: WeakEntity<AppShell>,
    state: Entity<AppState>,
    side: Side,
    /// The film for the header when the party has not loaded one here yet: a preview's.
    film: Option<FilmDetails>,
    root: FocusHandle,
    close: FocusHandle,
    copy: FocusHandle,
    new_code: FocusHandle,
    /// Let in and Turn away, for each knock shown.
    door: Vec<(FocusHandle, FocusHandle)>,
    /// Who each door row's buttons were made for: see [`Self::sync_door`].
    door_for: Vec<ConnId>,
    change: FocusHandle,
    pick_film: FocusHandle,
    share: FocusHandle,
    pass_on: FocusHandle,
    /// Host: a switch for each friend offered the shared file, by member id.
    streams: Vec<(u32, FocusHandle)>,
    /// Settings let this person share a video file of their own.
    may_share: bool,
    sources: Vec<(FocusHandle, usize)>,
    selected_slot: usize,
    subtitles: FocusHandle,
    audio: FocusHandle,
    start: FocusHandle,
    leave: FocusHandle,
    scroll: ScrollHandle,
    source_scroll: ScrollHandle,
    /// The host's Change list is open.
    changing: bool,
    copied: bool,
    presence: Tween,
    scrim: Tween,
    exit: Option<Exit>,
    art: Option<url::Url>,
    _state: Subscription,
    _images: Subscription,
}

impl PartyLobby {
    pub fn new(
        shell: WeakEntity<AppShell>,
        state: Entity<AppState>,
        side: Side,
        film: Option<FilmDetails>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let observer = cx.observe_in(&state, window, |lobby, _, window, cx| {
            lobby.follow_party(window, cx);
            cx.notify();
        });
        let services = state.read(cx).services.as_ref();
        let may_share = services.is_some_and(|services| services.settings().share_files);
        let images = state.read(cx).images.clone();
        let images = cx.observe(&images, |_, _, cx| cx.notify());
        let mut presence = Tween::fixed(0.0);
        presence.retarget(1.0, DURATION_STANDARD, Some(EASE_EDITORIAL), Instant::now());
        let mut scrim = Tween::fixed(0.0);
        scrim.retarget(1.0, DURATION_FAST, None, Instant::now());
        let root = cx.focus_handle().tab_stop(false);
        root.focus(window, cx);
        let lobby = Self {
            shell,
            state,
            side,
            film,
            root,
            close: cx.focus_handle(),
            copy: cx.focus_handle(),
            new_code: cx.focus_handle(),
            door_for: Vec::new(),
            door: (0..DOOR_ROWS)
                .map(|_| (cx.focus_handle(), cx.focus_handle()))
                .collect(),
            change: cx.focus_handle(),
            pick_film: cx.focus_handle(),
            share: cx.focus_handle(),
            pass_on: cx.focus_handle(),
            streams: Vec::new(),
            may_share,
            sources: Vec::new(),
            selected_slot: 0,
            subtitles: cx.focus_handle(),
            audio: cx.focus_handle(),
            start: cx.focus_handle(),
            leave: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            source_scroll: ScrollHandle::new(),
            changing: false,
            copied: false,
            presence,
            scrim,
            exit: None,
            art: None,
            _state: observer,
            _images: images,
        };
        lobby.announce(cx);
        lobby.preload(window, cx);
        lobby
    }

    fn can_hide(&self, cx: &gpui::App) -> bool {
        self.is_host()
            || self.state.read(cx).active_party().is_some_and(|party| {
                party.view.link == crate::party::Link::Live && party.media().is_none()
            })
    }

    fn finished(&self, cx: &gpui::App) -> bool {
        self.state.read(cx).active_party().is_none()
    }

    fn is_host(&self) -> bool {
        !matches!(self.side, Side::Member)
    }

    fn party<'a>(&self, cx: &'a gpui::App) -> Option<&'a PartyView> {
        self.state
            .read(cx)
            .party
            .live
            .as_ref()
            .map(|party| &party.view)
    }

    fn readiness(&self, cx: &gpui::App) -> Readiness {
        self.party(cx)
            .map_or_else(Readiness::default, |view| Readiness::of(&view.roster))
    }

    /// The film the header shows: the host's pick, or for a member, the film the party loaded.
    fn header_film(&self, cx: &gpui::App) -> Option<FilmDetails> {
        if let Side::Host(selection) = &self.side {
            return Some(selection.film.clone());
        }
        let state = self.state.read(cx);
        let media = state.party.live.as_ref().and_then(|party| party.media());
        state
            .playback
            .selection
            .as_ref()
            .map(|playing| &playing.film)
            .filter(|film| media.is_some_and(|media| media.film_id == film.id))
            .cloned()
            .or_else(|| self.film.clone())
    }

    /// Which episode the party watches, when it is a show.
    fn header_episode(&self, film: Option<&FilmDetails>, cx: &gpui::App) -> Option<String> {
        let media = || self.state.read(cx).party.live.as_ref()?.media();
        match &self.side {
            Side::Host(selection) => episode_name(film, &selection.film.id, &selection.video_id),
            _ => {
                let media = media()?;
                episode_name(film, &media.film_id, &media.video_id)
            }
        }
    }

    /// Host: tell the party what it will watch, so friends load it while the lobby is open.
    /// The host's own player, loading under the lobby, reports how far it got; a capture's
    /// made-up party has no player, so its host counts as ready.
    fn announce(&self, cx: &mut Context<Self>) {
        let Side::Host(selection) = &self.side else {
            return;
        };
        let party = self.state.read(cx).party.live.as_ref();
        let shared = party.and_then(|party| party.shares(&selection.film.id));
        let Some(media) = media_of(selection, shared) else {
            return;
        };
        let at = selection.start.seconds();
        self.state.update(cx, |state, _| {
            let link = state.host_link(&selection.groups, selection.source);
            let preview = state
                .party
                .live
                .as_ref()
                .is_some_and(crate::party::Party::is_preview);
            state.party_media(media, at, link);
            if preview {
                state.party_report(MemberState::Ready, at, None);
            }
        });
    }

    /// Host: open the pick, paused, in the player under the lobby, so Start plays at once.
    fn preload(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Side::Host(selection) = &self.side else {
            return;
        };
        let live =
            (self.state.read(cx).party.live.as_ref()).is_some_and(|party| !party.is_preview());
        if !live || selection.selected().is_none() {
            return;
        }
        let selection = (**selection).clone();
        let id = selection.film.id.clone();
        self.state
            .update(cx, |state, _| state.playback.selection = Some(selection));
        let shell = self.shell.clone();
        window.defer(cx, move |window, cx| {
            let _ = shell.update(cx, |shell, cx| shell.preload_party_film(id, window, cx));
        });
    }

    /// Host: the lobby closes without starting, so the copy loading under it closes too.
    fn close_preload(&self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.side, Side::Host(_)) {
            let shell = self.shell.clone();
            window.defer(cx, move |window, cx| {
                let _ = shell.update(cx, |shell, cx| shell.close_party_preload(window, cx));
            });
        }
    }

    pub(crate) fn set_changing(
        &mut self,
        changing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if changing
            && let Side::Host(selection) = &mut self.side
            && let Some(lookup) = self
                .state
                .read(cx)
                .sources
                .lookups
                .for_video(selection.film.kind, &selection.video_id)
        {
            for group in lookup.groups.iter() {
                if !matches!(&group.state, StreamState::Ready(streams) if !streams.is_empty()) {
                    continue;
                }
                // Only an addon with something new copies the shared groups.
                let at = selection.groups.iter().position(|g| g.addon == group.addon);
                match at.map(|at| (at, &selection.groups[at].state)) {
                    Some((_, StreamState::Ready(streams))) if !streams.is_empty() => {}
                    Some((at, _)) => Arc::make_mut(&mut selection.groups)[at] = group.clone(),
                    None => Arc::make_mut(&mut selection.groups).push(group.clone()),
                }
            }
        }
        self.changing = changing;
        self.change.focus(window, cx);
        cx.notify();
    }

    /// Host: play another source; friends reload the new release.
    fn choose_source(&mut self, source: SourceRef, window: &mut Window, cx: &mut Context<Self>) {
        if let Side::Host(selection) = &mut self.side {
            selection.source = source;
        }
        self.set_changing(false, window, cx);
        self.announce(cx);
        self.preload(window, cx);
    }

    fn follow_party(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        if self.finished(cx) {
            self.changing = false;
        }
        let started = !self.is_host()
            && self.party(cx).is_some_and(host_started)
            && state.party.pending_play.is_none()
            && state.party_blocked().is_none()
            && state
                .party
                .live
                .as_ref()
                .and_then(|party| party.media())
                .is_some_and(|media| {
                    state.playback.selection.as_ref().is_some_and(|playing| {
                        playing.film.id == media.film_id && playing.video_id == media.video_id
                    }) && self
                        .shell
                        .upgrade()
                        .is_some_and(|shell| shell.read(cx).playing_film(&media.film_id))
                });
        let start = matches!(self.side, Side::Host(_))
            && self.exit.is_none()
            && self.readiness(cx).can_start()
            && self
                .shell
                .upgrade()
                .is_some_and(|shell| shell.read(cx).starts_party());
        if self.state.read(cx).party.live.is_none() {
            self.leave_quietly(window, cx);
        } else if start {
            self.act(Command::StartWatching, window, cx);
        } else if started {
            self.act(Command::HostStarted, window, cx);
        }
    }

    /// The party went away elsewhere; there is nothing left to leave.
    fn leave_quietly(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.exit.is_none() {
            self.exit = Some(Exit::Leave);
            self.dismiss(cx);
        }
    }

    pub fn act(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if self.exit.is_some() {
            return;
        }
        let command = if command == Command::Escape && self.finished(cx) {
            Command::LeaveParty
        } else {
            command
        };
        if self.changing && command == Command::Escape {
            self.set_changing(false, window, cx);
            cx.stop_propagation();
            return;
        }
        if matches!(command, Command::StartWatching | Command::StartAnyway)
            && (!matches!(self.side, Side::Host(_))
                || self.changing
                || !self
                    .party(cx)
                    .is_some_and(|view| view.link == crate::party::Link::Live))
        {
            return;
        }
        if command == Command::LeaveParty
            && !self.finished(cx)
            && self.is_host()
            && self.readiness(cx).friends > 0
        {
            let shell = self.shell.clone();
            let _ = shell.update(cx, |shell, cx| shell.leave_or_ask(window, cx));
            return;
        }
        let exit = if command == Command::Escape && self.can_hide(cx) {
            Some(Exit::Hide)
        } else {
            decide(self.is_host(), &self.readiness(cx), command)
        };
        let Some(exit) = exit else {
            return;
        };
        self.exit = Some(exit);
        match exit {
            Exit::Hide => {
                if let Side::Host(selection) = &self.side {
                    self.state.update(cx, |state, _| {
                        if let Some(party) = state.party.live.as_mut() {
                            party.set_lobby_selection(Some(selection.clone()));
                        }
                    });
                }
                self.close_preload(window, cx);
            }
            Exit::Start => self.start(command == Command::StartAnyway, window, cx),
            Exit::Leave => {
                self.state.update(cx, |state, cx| state.leave_party(cx));
                let shell = self.shell.clone();
                let _ = shell.update(cx, |shell, cx| shell.leave_party_route(window, cx));
            }
            Exit::Browse => {
                self.state.update(cx, |state, _| state.party_stop());
                self.close_preload(window, cx);
            }
            Exit::Started | Exit::Choose => {}
        }
        self.dismiss(cx);
        cx.stop_propagation();
    }

    /// Host: the party leaves the lobby, held on the host's own player loading, and the
    /// player under the lobby shows. It opens here when it was not already loading.
    fn start(&mut self, anyway: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Side::Host(selection) = &self.side else {
            return;
        };
        let id = selection.film.id.clone();
        let preloaded = self
            .shell
            .upgrade()
            .is_some_and(|shell| shell.read(cx).playing_film(&id));
        if preloaded {
            self.state.update(cx, |state, _| state.party_start(anyway));
            return;
        }
        let selection = (**selection).clone();
        let at = selection.start.seconds();
        self.state.update(cx, |state, _| {
            state.party_report(MemberState::Loading, at, None);
            state.party_start(anyway);
            state.playback.selection = Some(selection);
        });
        let shell = self.shell.clone();
        let _ = shell.update(cx, |shell, cx| {
            shell.navigate(crate::router::Route::Player { id }, window, cx)
        });
    }

    /// The copied label holds long enough to read, then the button can be used again.
    fn show_copied(&mut self, cx: &mut Context<Self>) {
        self.copied = true;
        cx.notify();
        cx.spawn(async move |lobby, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(2))
                .await;
            let _ = lobby.update(cx, |lobby, cx| {
                lobby.copied = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// Member: the way out of what stops the film playing here.
    fn fix(&mut self, blocked: crate::party::Blocked, window: &mut Window, cx: &mut Context<Self>) {
        match blocked {
            crate::party::Blocked::SignedOut => {
                let shell = self.shell.clone();
                let _ = shell.update(cx, |shell, cx| shell.open_login(window, cx));
            }
            crate::party::Blocked::FilmNotFound | crate::party::Blocked::SourceFailed => {
                self.state
                    .update(cx, |state, cx| state.retry_party_film(cx));
            }
            crate::party::Blocked::NoDirect
            | crate::party::Blocked::Stopped
            | crate::party::Blocked::FileFailed => {
                self.state
                    .update(cx, |state, cx| state.retry_party_film(cx));
            }
            crate::party::Blocked::Offer => {
                self.state.update(cx, |state, cx| state.party_take_file(cx));
            }
            crate::party::Blocked::ChooseSource => self.act(Command::ChooseCopy, window, cx),
            crate::party::Blocked::NoAddons => {}
        }
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.presence
            .retarget(0.0, DURATION_FAST, Some(EASE_EDITORIAL), Instant::now());
        self.scrim
            .retarget(0.0, DURATION_FAST, None, Instant::now());
        cx.notify();
    }

    /// The tab order, top to bottom, of the controls showing now.
    fn tab_order(&self, cx: &gpui::App) -> Vec<FocusHandle> {
        let mut order = Vec::new();
        if self.finished(cx) {
            order.push(self.leave.clone());
            if self.is_host()
                || self.behind(cx)
                || self
                    .state
                    .read(cx)
                    .party
                    .live
                    .as_ref()
                    .is_some_and(|p| p.rejoin_invite().is_some())
            {
                order.push(self.start.clone());
            }
            return order;
        }
        match &self.side {
            Side::Host(_) if self.changing => {
                order.push(self.change.clone());
                if let Some((handle, _)) = self.sources.get(self.selected_slot) {
                    order.push(handle.clone());
                }
            }
            Side::Host(_) | Side::HostIdle => {
                order.push(self.close.clone());
                let knocks = self.party(cx).map_or(0, |view| view.knocks.len());
                for (admit, turn_away) in self.door.iter().take(knocks) {
                    order.push(admit.clone());
                    order.push(turn_away.clone());
                }
                if invite(self.party(cx)).is_some() {
                    order.push(self.copy.clone());
                }
                if self.party(cx).and_then(PartyView::room_code).is_some() {
                    order.push(self.new_code.clone());
                }
                if matches!(self.side, Side::Host(_)) && !self.shares(cx) {
                    order.push(self.change.clone());
                }
                order.push(self.pick_film.clone());
                if self.may_share && !self.opening_file(cx) {
                    order.push(self.share.clone());
                }
                order.extend(self.streams.iter().map(|(_, handle)| handle.clone()));
                order.push(self.leave.clone());
                if matches!(self.side, Side::Host(_))
                    && self.readiness(cx).friends > 0
                    && self
                        .party(cx)
                        .is_some_and(|view| view.link == crate::party::Link::Live)
                {
                    order.push(self.start.clone());
                }
            }
            Side::Member => {
                if self.can_hide(cx) {
                    order.push(self.close.clone());
                }
                order.push(self.subtitles.clone());
                order.push(self.audio.clone());
                if self.passes_on(cx).is_some() {
                    order.push(self.pass_on.clone());
                }
                order.push(self.leave.clone());
                let state = self.state.read(cx);
                if state
                    .party_blocked()
                    .is_some_and(|blocked| blocked != crate::party::Blocked::NoAddons)
                    || state
                        .party
                        .live
                        .as_ref()
                        .is_some_and(|party| party.rejoin_invite().is_some())
                {
                    order.push(self.start.clone());
                }
            }
        }
        order
    }

    fn move_source(&self, backward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.sources.is_empty() {
            return;
        }
        let next = match self
            .sources
            .iter()
            .position(|(handle, _)| handle.is_focused(window))
        {
            None => self.selected_slot,
            Some(i) if backward => i.saturating_sub(1),
            Some(i) => (i + 1).min(self.sources.len() - 1),
        };
        let (handle, row) = &self.sources[next];
        handle.focus(window, cx);
        self.source_scroll.scroll_to_item(*row);
        cx.notify();
        cx.stop_propagation();
    }

    fn cycle(&self, backward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.changing && !self.sources.is_empty() {
            if self.change.is_focused(window) {
                self.move_source(false, window, cx);
            } else {
                self.change.focus(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        let handles = self.tab_order(cx);
        let next = match handles.iter().position(|handle| handle.is_focused(window)) {
            Some(current) if backward => (current + handles.len() - 1) % handles.len(),
            Some(current) => (current + 1) % handles.len(),
            None if backward => handles.len() - 1,
            None => 0,
        };
        handles[next].focus(window, cx);
        cx.stop_propagation();
    }
}

/// Knocks shown at once: as many as the host lets wait.
pub(super) const DOOR_ROWS: usize = 4;

impl PartyLobby {
    /// A row's buttons belong to whoever waits in it: when someone else moves into the row,
    /// its old handles go, so a focused "Let in" never lets in the next person.
    pub(super) fn sync_door(&mut self, cx: &mut Context<Self>) {
        let knocks: Vec<ConnId> = self
            .party(cx)
            .map(|view| view.knocks.iter().map(|knock| knock.conn).collect())
            .unwrap_or_default();
        if knocks == self.door_for {
            return;
        }
        for (at, row) in self.door.iter_mut().enumerate() {
            if knocks.get(at) != self.door_for.get(at) {
                *row = (cx.focus_handle(), cx.focus_handle());
            }
        }
        self.door_for = knocks;
    }

    /// Each friend keeps their own switch, whoever else comes or goes.
    pub(super) fn sync_streams(&mut self, cx: &mut Context<Self>) {
        let friends: Vec<u32> = self
            .party(cx)
            .map(|view| view.roster.iter().filter(|row| row.stream.is_some()))
            .map(|rows| rows.map(|row| row.member.member_id).collect())
            .unwrap_or_default();
        self.streams.retain(|(id, _)| friends.contains(id));
        for id in friends {
            if !self.streams.iter().any(|(known, _)| *known == id) {
                self.streams.push((id, cx.focus_handle()));
            }
        }
    }

    /// Host: the lobby is on a video file streamed from this computer.
    pub(super) fn shares(&self, cx: &gpui::App) -> bool {
        let party = self.state.read(cx).party.live.as_ref();
        matches!(&self.side, Side::Host(_)) && party.is_some_and(crate::party::Party::is_sharing)
    }

    pub(super) fn opening_file(&self, cx: &gpui::App) -> bool {
        let party = self.state.read(cx).party.live.as_ref();
        party.is_some_and(crate::party::Party::opening_file)
    }

    /// Member: whether they pass the host's file on, while the host shares one.
    pub(super) fn passes_on(&self, cx: &gpui::App) -> Option<bool> {
        self.state.read(cx).party.live.as_ref()?.passes_on()
    }
}

/// The host's invite, as the party hands it out.
fn invite(view: Option<&PartyView>) -> Option<String> {
    view?.share_link()
}

/// What the party watches when the host plays `selection`.
fn media_of(selection: &PlaybackSelection, shared: Option<SharedInfo>) -> Option<PartyMedia> {
    let group = selection.groups.get(selection.source.group)?;
    let StreamState::Ready(streams) = &group.state else {
        return None;
    };
    Some(PartyMedia {
        film_id: selection.film.id.clone(),
        kind: selection.film.kind,
        video_id: selection.video_id.clone(),
        title: selection.film.name.chars().take(200).collect(),
        release: PartyRelease::of(group, streams.get(selection.source.stream)?),
        shared,
    })
}

/// A made-up lobby for `--open-party-lobby` captures: the host, one friend ready and one
/// still loading.
pub fn preview(host: bool) -> PartyView {
    use crate::party::{InviteLink, Link, Role};
    use panorama_core::party::{HostSettings, MemberView};
    let person = |member_id, name: &str, state, is_host| RosterRow {
        member: MemberView {
            aside: None,
            member_id,
            name: name.into(),
            state,
            late: false,
            release_matched: true,
            is_host,
            problem: None,
        },
        path: None,
        stream: None,
    };
    let mut view = crate::party::worst_case(PartyView {
        role: if host {
            Role::Host {
                invite: Some(InviteLink::preview()),
                settings: HostSettings::default(),
            }
        } else {
            Role::Member
        },
        link: Link::Live,
        roster: vec![
            person(0, "Billy", MemberState::Ready, true),
            person(1, "Sam", MemberState::Paused, false),
            person(2, "Rina", MemberState::Loading, false),
            person(3, "Kim", MemberState::Away, false),
            {
                let mut dee = person(4, "Dee", MemberState::Failed, false);
                dee.member.problem = Some(panorama_core::party::Problem::Unreachable);
                dee
            },
        ],
        anyone_controls: false,
        notices: Vec::new(),
        sync: crate::party::PartySync {
            subtitles: true,
            audio: false,
        },
        me: (!host).then_some(1),
        gate: (!host).then_some(Gate::Lobby),
        different_length: false,
        sound: Default::default(),
        sound_epoch: 0,
        wants_sound: false,
        resumes: false,
        can_play_on: false,
        relayed: Vec::new(),
        waits_for_slow: None,
        behind: false,
        no_wait: false,
        code: None,
        knocks: Vec::new(),
    });
    crate::party::preview_door(&mut view);
    view
}

#[cfg(test)]
mod tests;
