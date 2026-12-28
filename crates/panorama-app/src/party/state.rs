//! The party on `AppState`: start, join, leave, settings, and what the player feeds in.
use super::{
    EndReason, GuestCopy, PartyHealth, PartySync, PartyView, Role, default_name, display_name,
    seat::{GuestSeat, HostSeat, HostSource, Seat, Sharing, TakeStage, Taking, rejoin_delay},
    service::{self, Event, Input},
    share::{self, Local, ShareError},
};
use crate::{
    app_state::{Account, AppState},
    playback::{host::Command, launch::Pick, selection::PlaybackSelection},
};
use futures::StreamExt;
use gpui::{Context, Task};
use panorama_core::{
    addons::{FilmDetails, Kind, ResourceEvent},
    net::Priority,
    party::{
        Action, Compatibility, ConnId, Gate, Hidden, HostLink, HostSettings, MemberState,
        PartyMedia, Problem, ReleaseMetadata, SoundBatch, SoundMatch, SourceHealth, TimelineOffset,
        TrackChoice,
        media::{SharedInfo, Uploads},
        transport::{InviteError, parse_join},
    },
    store::Key,
};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use tokio::sync::mpsc::UnboundedSender;

const NAME: &str = "party.name";

/// The party this window is in, from start until the user leaves. An ended party stays, so
/// its reason shows, until left.
pub struct Party {
    pub view: PartyView,
    inputs: UnboundedSender<Input>,
    service: Option<tokio::task::JoinHandle<()>>,
    /// What only a host, or only a friend, has. It never changes kind.
    seat: Seat,
    _events: Task<()>,
}

/// How long setting up for the host's file may take before this person hears it didn't work. It
/// takes a moment, but it can wait on a party connection that never comes back.
const TAKE_WITHIN: Duration = Duration::from_secs(20);
/// Times this person agreed to a file, in any party, to tell the last one's wait from an earlier
/// one's, which may outlast its party.
static TAKES: AtomicU64 = AtomicU64::new(0);

/// Why a friend can't play the party's film, each with its own way out.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Blocked {
    SignedOut,
    NoAddons,
    FilmNotFound,
    SourceFailed,
    /// None of this person's copies is certain to be the host's, so they choose.
    ChooseSource,
    /// The host streams its own file, and this person has yet to agree to connect to it.
    Offer,
    /// The host's file can't be reached from here.
    NoDirect,
    /// The host stopped streaming its file to this person.
    Stopped,
    /// The host's file arrives but won't play here.
    FileFailed,
}

impl Blocked {
    pub fn text(self) -> &'static str {
        match self {
            Self::SignedOut => "Sign in to watch with the party",
            Self::NoAddons => {
                "None of your addons stream films. Add one in Stremio to watch with the party"
            }
            Self::FilmNotFound => "Couldn't find this film in your addons",
            Self::SourceFailed => "Your copy of this film won't play",
            Self::ChooseSource => "Choose a copy to watch with the party",
            Self::Offer => {
                "The host is streaming this video from their computer. If you watch, the host and \
                 friends who pass it on can see your internet address."
            }
            Self::NoDirect => {
                "Couldn’t connect straight to the host’s computer. One of your networks may not \
                 allow it"
            }
            Self::Stopped => "The host stopped streaming this video to you",
            Self::FileFailed => "The host’s video won’t play on this computer",
        }
    }

    /// Whether only the lobby can answer this, with the host's file open in a `player` that last
    /// said that. One with something loaded, playing or paused, is left to it.
    pub(crate) fn needs_lobby(self, player: Option<MemberState>) -> bool {
        match self {
            Self::Offer | Self::Stopped => true,
            Self::NoDirect | Self::FileFailed => {
                use MemberState::{Buffering, Failed, Loading};
                matches!(player, Some(Loading | Buffering | Failed))
            }
            _ => false,
        }
    }

    /// The sentence this person reads, naming the addon when the source lookup knows it.
    fn line(self, trouble: Option<&(Problem, Option<String>)>, episode: bool) -> String {
        match (self, trouble) {
            (Self::SourceFailed, Some((problem, addon))) => {
                crate::film_display::trouble_text(*problem, addon.as_deref(), episode)
            }
            _ if episode => self.text().replace("this film", "this episode"),
            _ => self.text().to_owned(),
        }
    }

    /// The reason the rest of the party sees.
    pub(super) fn problem(self, trouble: Option<&(Problem, Option<String>)>) -> Option<Problem> {
        Some(match self {
            Self::SignedOut => Problem::SignedOut,
            Self::NoAddons => Problem::NoAddons,
            Self::FilmNotFound => Problem::FilmNotFound,
            Self::SourceFailed => trouble.map_or(Problem::WontPlay, |(problem, _)| *problem),
            Self::NoDirect => Problem::NoDirect,
            Self::FileFailed => Problem::WontPlay,
            Self::ChooseSource | Self::Offer | Self::Stopped => return None,
        })
    }

    fn of(account: &Account, known: bool, no_addons: bool, lookup_failed: bool) -> Option<Self> {
        if lookup_failed {
            return Some(Self::FilmNotFound);
        }
        match account {
            _ if !known => None,
            Account::Authenticating => None,
            Account::SignedIn(_) => no_addons.then_some(Self::NoAddons),
            Account::SignedOut | Account::Error(_) => Some(Self::SignedOut),
        }
    }
}

impl Party {
    /// A preview friend's party has its film chosen, as it would once the host picked one.
    pub fn preview_film(&mut self, film: &panorama_core::addons::FilmDetails) {
        self.set_media(PartyMedia {
            film_id: film.id.clone(),
            kind: film.kind,
            video_id: film.id.clone(),
            title: film.name.clone(),
            release: panorama_core::party::PartyRelease {
                cached: None,
                addon: "preview".into(),
                torrent: None,
                label: String::new(),
                binge_group: None,
                file_name: None,
                file_size: None,
            },
            shared: None,
        });
    }

    /// A preview party around a shared video: the host streams it, or a friend is offered it.
    pub fn preview_shared(&mut self, info: SharedInfo) {
        match &mut self.seat {
            Seat::Host(host) => {
                host.sharing = Sharing::On(info);
                share::preview_viewers(&mut self.view);
            }
            Seat::Guest(guest) => guest.film.taking = Some(Taking::offered(info)),
        }
    }

    /// A party with a fixed view and no network, for `--party-preview` captures.
    pub fn preview(view: PartyView) -> Self {
        let (inputs, _) = tokio::sync::mpsc::unbounded_channel();
        Self::new(view, inputs, None, Task::ready(()))
    }

    fn new(
        view: PartyView,
        inputs: UnboundedSender<Input>,
        service: Option<tokio::task::JoinHandle<()>>,
        events: Task<()>,
    ) -> Self {
        let seat = match view.role {
            Role::Host { .. } => Seat::Host(Box::default()),
            Role::Member => Seat::Guest(Box::default()),
        };
        Self {
            view,
            inputs,
            service,
            seat,
            _events: events,
        }
    }

    fn host(&self) -> Option<&HostSeat> {
        match &self.seat {
            Seat::Host(host) => Some(host),
            Seat::Guest(_) => None,
        }
    }

    fn host_mut(&mut self) -> Option<&mut HostSeat> {
        match &mut self.seat {
            Seat::Host(host) => Some(host),
            Seat::Guest(_) => None,
        }
    }

    fn guest(&self) -> Option<&GuestSeat> {
        match &self.seat {
            Seat::Guest(guest) => Some(guest),
            Seat::Host(_) => None,
        }
    }

    fn guest_mut(&mut self) -> Option<&mut GuestSeat> {
        match &mut self.seat {
            Seat::Guest(guest) => Some(guest),
            Seat::Host(_) => None,
        }
    }

    fn set_media(&mut self, media: PartyMedia) {
        match &mut self.seat {
            Seat::Host(host) => host.media = Some(media),
            Seat::Guest(guest) => guest.film.media = Some(media),
        }
    }

    fn copy_mut(&mut self) -> Option<&mut GuestCopy> {
        self.guest_mut()?.copy.as_mut()
    }

    /// Member: the file the host streams, and how far this person is with taking it.
    fn taking(&self) -> Option<&Taking> {
        self.guest()?.film.taking.as_ref()
    }

    /// Host: the film picked in the lobby, to come back to.
    pub(crate) fn lobby_selection(&self) -> Option<&PlaybackSelection> {
        self.host()?.lobby_selection.as_deref()
    }

    pub(crate) fn set_lobby_selection(&mut self, selection: Option<Box<PlaybackSelection>>) {
        if let Some(host) = self.host_mut() {
            host.lobby_selection = selection;
        }
    }

    pub(crate) fn take_lobby_selection(&mut self) -> Option<Box<PlaybackSelection>> {
        self.host_mut()?.lobby_selection.take()
    }

    /// Member: the host's own link to what plays, as far as the host shared it.
    pub(crate) fn host_source(&self) -> Option<&HostSource> {
        Some(&self.guest()?.film.host_source)
    }

    /// Member: how many times the host switched the source of what plays.
    pub fn switches(&self) -> u32 {
        self.guest().map_or(0, |guest| guest.switches)
    }

    /// A preview friend watching their own copy of `media`, set `offset` apart from the host's.
    pub fn preview_copy(
        &mut self,
        media: PartyMedia,
        mine: Option<ReleaseMetadata>,
        offset: TimelineOffset,
    ) {
        if let Some(guest) = self.guest_mut() {
            guest.copy = mine.map(|mine| GuestCopy {
                offset,
                ..GuestCopy::new(media.clone(), mine)
            });
        }
        self.set_media(media);
    }

    /// A preview friend who matches by sound, with an offset they set themselves or not.
    pub fn preview_matching(&mut self, by_hand: bool) {
        let matching = self.view.sound != SoundMatch::Off;
        if let Some(guest) = self.guest_mut() {
            guest.matching = matching;
            if let Some(copy) = &mut guest.copy {
                copy.by_hand = by_hand;
            }
        }
    }

    /// Member: whether this person asked for matching by sound.
    pub fn matching(&self) -> bool {
        self.guest().is_some_and(|guest| guest.matching)
    }

    fn opening_copy(&self) -> bool {
        self.guest().is_some_and(|guest| guest.film.opening_copy)
    }

    /// Whether the local player should listen to itself: only while what it hears is used.
    pub fn needs_sound(&self) -> bool {
        if self.view.link != super::Link::Live {
            return false;
        }
        if self.view.is_host() {
            return self.view.wants_sound;
        }
        self.matching()
            && !self.opening_copy()
            && !matches!(self.view.sound, SoundMatch::Off | SoundMatch::DifferentCut)
    }

    /// Member: turns matching on or off. Turning it on, or asking again, also takes back an
    /// offset set by hand.
    fn set_matching(&mut self, on: bool) {
        // After a cut the old evidence is spent; otherwise what was found still holds.
        let fresh = on != self.matching() || self.view.sound == SoundMatch::DifferentCut;
        let Some(guest) = self.guest_mut() else {
            return;
        };
        guest.matching = on;
        if let Some(copy) = &mut guest.copy {
            copy.by_hand &= !on;
            copy.before_likely = None;
        }
        if fresh {
            self.restart_matching();
        } else {
            self.follow_sound();
        }
    }

    fn restart_matching(&mut self) {
        let on = self.matching();
        self.view.sound_epoch += 1;
        self.view.sound = if on {
            SoundMatch::Listening
        } else {
            SoundMatch::Off
        };
        self.send(Input::Listen {
            on,
            epoch: self.view.sound_epoch,
        });
    }

    /// Member: moves this copy to the offset its sound agreed on, unless it was set by hand. One
    /// that was only likely, and that nothing since bears out, is taken back.
    fn follow_sound(&mut self) {
        let before = |party: &mut Self| party.copy_mut()?.before_likely.take();
        match self.view.sound {
            SoundMatch::Matched(found) => {
                before(self);
                self.move_to(found);
            }
            SoundMatch::NoMatch => {
                if let Some(before) = before(self) {
                    self.move_to(before);
                }
            }
            _ => {}
        }
    }

    /// Member: takes the likely offset without waiting to be sure of it. Matching goes on and
    /// still corrects it.
    fn use_likely(&mut self) {
        if let SoundMatch::Likely(found) = self.view.sound {
            let before = self.copy().map(|copy| copy.offset);
            self.move_to(found);
            if let Some(copy) = self.copy_mut().filter(|copy| Some(copy.offset) != before) {
                copy.before_likely = copy.before_likely.or(before);
            }
        }
    }

    fn move_to(&mut self, found: TimelineOffset) {
        if !self.matching() || self.opening_copy() || self.copy().is_none() {
            return;
        }
        let Some(copy) = self
            .copy_mut()
            .filter(|copy| !copy.by_hand && !copy.runs_at(found))
        else {
            return;
        };
        copy.offset = found;
        self.send(Input::Offset(found));
    }

    /// Takes the service's latest view. Sound moves the copy when a match is made, never from
    /// one still on its way for a copy since replaced.
    fn show(&mut self, mut view: PartyView) {
        if view.sound_epoch != self.view.sound_epoch {
            view.sound_epoch = self.view.sound_epoch;
            view.sound = self.view.sound;
        }
        let news = view.sound != self.view.sound;
        let apart = view.different_length && !self.view.different_length;
        self.view = view;
        if news {
            self.follow_sound();
        }
        if apart {
            self.match_if_apart();
        }
    }

    /// A copy that isn't the host's file, or runs a different length, is matched by sound
    /// without anyone asking, unless this person turned that off. A file streamed from the host
    /// is the host's own, chunk by chunk, so there is nothing to find.
    fn match_if_apart(&mut self) {
        if (self.hosts_media()).is_some_and(|media| media.shared.is_some()) {
            return;
        }
        let differs = self.view.different_length
            || self.copy().is_some_and(|copy| {
                !copy
                    .mine
                    .against(&(&copy.host.release).into())
                    .is_same_release()
            });
        // An offset set by hand is the friend's own call, as much as turning matching off.
        let by_hand = self.copy().is_some_and(|copy| copy.by_hand);
        let may = self
            .guest()
            .is_some_and(|guest| !guest.matching && !guest.declined_matching);
        if differs && may && !by_hand {
            self.set_matching(true);
        }
    }

    /// Member: what the host plays, kept across a dropped connection until it says again.
    fn hosts_media(&self) -> Option<&PartyMedia> {
        self.guest()?.hosts_media()
    }

    /// Member: the copy agreed for what the host plays now.
    pub fn copy(&self) -> Option<&GuestCopy> {
        let media = self.hosts_media()?;
        let copy = self.guest()?.copy.as_ref();
        copy.filter(|copy| copy.host == *media)
    }

    /// Member: whether `mine` may play without asking: the host's own file, or the copy this
    /// person agreed to.
    pub fn may_play(&self, mine: &ReleaseMetadata) -> bool {
        self.hosts_media().is_some_and(|media| {
            // The host's own file is the only copy there is.
            media.shared.is_some()
                || match mine.against(&(&media.release).into()) {
                    Compatibility::Exact => true,
                    found if found.blocked() => false,
                    _ => self.copy().is_some_and(|copy| mine.is_copy(&copy.mine)),
                }
        })
    }

    /// Host: the shared file `film_id` plays, for everyone hearing what the party watches.
    pub(crate) fn shares(&self, film_id: &str) -> Option<SharedInfo> {
        let host = self.host()?;
        let picked = match &host.sharing {
            Sharing::On(info) => Some(*info),
            _ => None,
        };
        // Still so while another file is being opened.
        let watched = host.media.as_ref().and_then(|media| media.shared);
        [picked, watched]
            .into_iter()
            .flatten()
            .find(|info| share::film_id(*info) == film_id)
    }

    /// Why the party ended. A film streamed from the host's computer ends with it.
    pub(crate) fn ended_text(&self, reason: EndReason) -> &'static str {
        let host = self.view.is_host();
        if self.media().is_some_and(|media| media.shared.is_some()) {
            super::lobby_ended_text(reason, host)
        } else {
            super::ended_text(reason, host)
        }
    }

    /// Host: the party streams the host's own file right now.
    pub(crate) fn is_sharing(&self) -> bool {
        self.view.is_host() && self.media().is_some_and(|media| media.shared.is_some())
    }

    /// Member: the party watches the host's own file, so this person's copy is the host's.
    pub(crate) fn takes_file(&self) -> bool {
        self.taking().is_some()
    }

    /// Host: a picked file is being opened.
    pub(crate) fn opening_file(&self) -> bool {
        self.host()
            .is_some_and(|host| matches!(host.sharing, Sharing::Opening(_)))
    }

    /// Host: why the last picked file could not be shared.
    pub(crate) fn share_error(&self) -> Option<ShareError> {
        match self.host()?.sharing {
            Sharing::Failed(error) => Some(error),
            _ => None,
        }
    }

    /// Member: whether they pass the file they stream on to others, once they stream one.
    pub(crate) fn passes_on(&self) -> Option<bool> {
        let guest = self.guest()?;
        let taking = guest.film.taking.as_ref()?;
        (!matches!(taking.stage, TakeStage::Failed)).then_some(guest.passes_on)
    }

    /// Member: this person chose `mine` themselves. Only their own player moves.
    fn accept(&mut self, mine: ReleaseMetadata) {
        let Some(media) = self.hosts_media().cloned() else {
            return;
        };
        if self.copy().is_none_or(|copy| copy.mine != mine) {
            self.replace_copy(Some(GuestCopy::new(media, mine)));
            if let Some(guest) = self.guest_mut() {
                guest.film.opening_copy = true;
            }
        }
        if let Some(guest) = self.guest_mut() {
            guest.film.source_failed = false;
            guest.film.trouble = None;
        }
        self.send(Input::Detour);
    }

    /// Member: `mine` opened. A copy nobody agreed to starts with no offset.
    fn plays(&mut self, mine: Option<ReleaseMetadata>) {
        let Some(media) = self.hosts_media().cloned() else {
            return;
        };
        let same =
            (self.copy().zip(mine.as_ref())).is_some_and(|(copy, mine)| mine.is_copy(&copy.mine));
        if !same && (self.copy().is_some() || mine.is_some()) {
            let copy = mine
                .filter(|mine| self.may_play(mine))
                .map(|mine| GuestCopy::new(media, mine));
            self.replace_copy(copy);
        } else if self.opening_copy() && self.matching() {
            // Anything matched since it was chosen was about the copy before it.
            self.restart_matching();
        }
        if let Some(guest) = self.guest_mut() {
            guest.film.opening_copy = false;
        }
        self.tell_copy();
        self.match_if_apart();
    }

    /// Another copy starts with no offset, and what its sound matched is found afresh.
    fn replace_copy(&mut self, copy: Option<GuestCopy>) {
        if let Some(guest) = self.guest_mut() {
            guest.copy = copy;
        }
        if self.matching() {
            self.restart_matching();
        }
    }

    /// Member: tells the party which copy plays here and how far it runs from the host's.
    fn tell_copy(&self) {
        let matched = self.copy().is_some_and(|copy| {
            copy.mine
                .against(&(&copy.host.release).into())
                .is_same_release()
        });
        self.send(Input::Release {
            matched,
            same_title: self.same_title(),
        });
        self.send(Input::Offset(
            self.copy()
                .map_or_else(Default::default, |copy| copy.offset),
        ));
    }

    /// Member: whether the copy here is surely of what the host plays, so sound both play is no
    /// theme two episodes share.
    fn same_title(&self) -> bool {
        self.hosts_media()
            .is_some_and(|media| media.kind == Kind::Movie)
            || self.copy().is_some_and(|copy| {
                let host = (&copy.host.release).into();
                copy.mine.same_episode(&host) || copy.mine.against(&host) == Compatibility::Exact
            })
    }

    /// Member: notes the release that opened here for the episode the host plays.
    fn keep_release(&mut self, release: Option<String>) {
        let episode = self.hosts_media().filter(|media| media.kind != Kind::Movie);
        let release = episode
            .zip(release)
            .map(|(media, release)| (media.film_id.clone(), media.video_id.clone(), release));
        if let Some(guest) = self.guest_mut() {
            guest.last_release = release;
        }
    }

    /// Member: the release this person played the show's previous episode from. When the host's
    /// own file can't be found for this one it plays without asking again; how far apart the
    /// two run is still found afresh, as for any new copy.
    fn carries(&self, film_id: &str, video_id: &str) -> Option<&str> {
        let (show, episode, release) = self.guest()?.last_release.as_ref()?;
        (show == film_id && episode != video_id).then_some(release.as_str())
    }

    /// Member: how to find this person's copy of what the host plays.
    fn pick(&self) -> Option<Pick> {
        Some(Pick::Party {
            host: self.hosts_media()?.release.clone(),
            accepted: self.copy().map(|copy| Box::new(copy.mine.clone())),
        })
    }

    /// A made-up party for captures: nothing runs behind it.
    pub(crate) fn is_preview(&self) -> bool {
        self.service.is_none()
    }

    /// Host: the party still waits in the lobby for Start, with this film picked. A party
    /// still starting up has no gate yet, and nothing can have started it.
    pub(crate) fn in_lobby_with(&self, film_id: &str, video_id: &str) -> bool {
        self.view.is_host()
            && matches!(self.view.gate, None | Some(Gate::Lobby))
            && self
                .media()
                .is_some_and(|media| media.film_id == film_id && media.video_id == video_id)
    }

    pub(crate) fn shutdown(self) -> Option<tokio::task::JoinHandle<()>> {
        self.service
    }

    pub fn media(&self) -> Option<&PartyMedia> {
        match &self.seat {
            Seat::Host(host) => host.media.as_ref(),
            Seat::Guest(guest) => guest.film.media.as_ref(),
        }
    }

    pub fn host_tracks(&self) -> Option<&TrackChoice> {
        self.guest()?.film.host_tracks.as_ref()
    }

    pub fn reconnecting(&self) -> bool {
        self.view.ended() == Some(EndReason::Reconnecting)
            || (self.guest().is_some_and(|guest| guest.retry.tries > 0)
                && matches!(
                    self.view.link,
                    super::Link::Starting | super::Link::Connecting
                ))
    }

    pub(crate) fn same_invite(&self, raw: &str) -> bool {
        match &self.view.role {
            Role::Host { invite, .. } => invite.as_ref().map(|link| link.as_str()),
            Role::Member => self.guest().and_then(|guest| guest.invite.as_deref()),
        }
        .map(str::to_owned)
        .into_iter()
        .chain(self.guest().and_then(|guest| guest.came_by.clone()))
        // A host's own short link names its party as well as the full invite does.
        .chain(self.view.room_code().map(|code| code.short_link()))
        .any(|current| super::handoff::same_party(&current, raw))
    }

    /// Whether the paused party plays again by itself once those it waits for are ready, so a
    /// press of pause means it should not.
    pub fn resumes_by_itself(&self) -> bool {
        self.steers_playback()
            && (self.view.resumes || matches!(self.view.gate, Some(Gate::Waiting(_))))
    }

    /// Whether the user's play, pause and seek go through the party instead of the player.
    pub fn steers_playback(&self) -> bool {
        self.view.link == super::Link::Live && (!self.view.is_host() || self.media().is_some())
    }

    /// Whether opening this video would take a friend off what the party is watching.
    pub fn pulls_friend_away(&self, film_id: &str, video_id: &str) -> bool {
        self.view.ended().is_none()
            && !self.view.is_host()
            && self
                .media()
                .is_none_or(|media| media.film_id != film_id || media.video_id != video_id)
    }

    /// The host's Play reaches everyone once friends are in.
    pub fn plays_for_everyone(&self) -> bool {
        self.view.is_host()
            && self.view.ended().is_none()
            && self.view.roster.iter().any(|row| !row.member.is_host)
    }

    /// What the party pill says, for this person outside the player.
    pub fn pill_label(&self) -> String {
        match self.view.roster.len() {
            0 | 1 => "Watch party".to_owned(),
            count => format!("Watch party · {count}"),
        }
    }

    /// Member: takes out what joining the same party again keeps.
    fn keep(&mut self) -> Option<Box<GuestSeat>> {
        let no_wait = self.no_wait_film();
        let mut kept = std::mem::take(self.guest_mut()?).rejoining();
        kept.no_wait = no_wait;
        Some(Box::new(kept))
    }

    fn take_up(&mut self, kept: Box<GuestSeat>) {
        self.seat = Seat::Guest(kept);
        if self.matching() {
            self.restart_matching();
        }
    }

    /// The link to rejoin with, once the connection to the host dropped. A party that ended
    /// on purpose has nothing to rejoin.
    pub fn rejoin_invite(&self) -> Option<&str> {
        matches!(
            self.view.ended(),
            Some(EndReason::Lost | EndReason::Failed(_))
        )
        .then(|| self.guest()?.invite.as_deref())
        .flatten()
    }

    /// Member: tells the party what it hasn't heard of this person, `blocked` being what stops
    /// them. The player's own word goes out each time it speaks, as `spoke` says it just did.
    fn speak(&self, blocked: Option<Blocked>, spoke: bool) {
        let Some(guest) = self.guest() else {
            return;
        };
        let next = guest.film.outbound(blocked);
        let mut told = guest.film.told.replace(Some(next));
        if spoke && let Some(told) = &mut told {
            told.report = None;
        }
        for input in next.news(told) {
            self.send(input);
        }
    }

    /// Member: this person agreed to stream the file they are offered, and how often they have.
    fn agree(&mut self) -> Option<(SharedInfo, u64)> {
        let guest = self.guest_mut()?;
        let taking = (guest.film.taking.as_mut())
            .filter(|taking| matches!(taking.stage, TakeStage::Offered | TakeStage::Failed))?;
        let take = TAKES.fetch_add(1, Ordering::Relaxed);
        taking.stage = TakeStage::Starting(take);
        Some((taking.info, take))
    }

    /// Member: whether setting up for the file agreed to the `take`th time took too long. If it
    /// still comes, it still counts.
    fn gives_up_taking(&mut self, take: u64) -> bool {
        let late = (self.guest_mut())
            .and_then(|guest| guest.film.taking.as_mut())
            .filter(|taking| matches!(taking.stage, TakeStage::Starting(at) if at == take));
        late.map(|taking| taking.stage = TakeStage::Failed)
            .is_some()
    }

    /// Member: what this person asked not to be waited for, asked now or before a drop.
    fn no_wait_film(&self) -> Option<(String, String)> {
        let asked = || {
            let media = self.hosts_media().filter(|_| self.view.no_wait)?;
            Some((media.film_id.clone(), media.video_id.clone()))
        };
        self.guest()?.no_wait.clone().or_else(asked)
    }

    /// Member: whether the player still has open what the host plays, `media`, after the
    /// connection dropped.
    fn take_resume(&mut self, media: &PartyMedia) -> bool {
        self.guest_mut().is_some_and(|guest| {
            guest.resume.take().as_ref() == Some(media) && guest.film.open_at().is_some()
        })
    }

    /// Member: goes on with `media`, which stayed open here while the connection was gone. Its
    /// player is only moved if the party is elsewhere by now.
    fn resume(&mut self, media: PartyMedia) {
        self.set_media(media);
        self.tell_copy();
        let Some(guest) = self.guest() else {
            return;
        };
        let Some((state, position, duration)) = guest.film.open_at() else {
            return;
        };
        self.send(Input::Resumed {
            state,
            position,
            duration,
        });
        let told = guest.film.told.get();
        guest.film.told.set(told.map(|told| super::seat::Outbound {
            report: guest.film.said.get().map(|(word, _)| word),
            ..told
        }));
    }

    /// When to join again on its own after the connection dropped, while tries remain. A
    /// first join that never got in has no connection to lose, so it stays a plain failure.
    fn rejoin_after(&self, now: Instant) -> Option<Duration> {
        self.rejoin_invite()?;
        let retry = self.guest()?.retry;
        if self.view.me.is_none() && retry.tries == 0 {
            return None;
        }
        let since = (retry.dropped_at).map_or(Duration::ZERO, |at| now.duration_since(at));
        rejoin_delay(retry.tries, since)
    }

    fn send(&self, input: Input) {
        let _ = self.inputs.send(input);
    }

    /// Announces `media` unless the party already has it.
    fn announce(&mut self, media: PartyMedia, at: f64, link: Option<HostLink>) {
        if self.media() != Some(&media) {
            self.move_on(&media);
            self.set_media(media.clone());
            self.send(Input::Media { media, at, link });
        }
    }

    /// Host: the party moves on to `next`, which ends the sharing of any other file. The same
    /// film from another source is no move, so a file picked meanwhile stays.
    fn move_on(&mut self, next: &PartyMedia) {
        if self
            .media()
            .is_some_and(|media| media.film_id == next.film_id && media.video_id == next.video_id)
        {
            return;
        }
        if let Some(info) = self.media().and_then(|media| media.shared) {
            self.send(Input::Unshare(info));
        }
        let picked = self.host().map(|host| &host.sharing);
        if !matches!(picked, Some(Sharing::On(info)) if Some(*info) == next.shared) {
            self.drop_pick();
        }
    }

    /// Host: where the file is that `ask` got ready, unless the host has moved on since. It is
    /// held to `limit`, which may have changed while it was opening.
    fn opened_file(
        &mut self,
        ask: u64,
        opened: Option<SharedInfo>,
        limit: Option<u64>,
    ) -> Option<PathBuf> {
        if let Some(host) = self.host()
            && ask == host.share_asks
            && let Sharing::Opening(path) = &host.sharing
        {
            if opened.is_some() {
                self.send(Input::ShareLimit(limit));
            }
            return Some(path.clone());
        }
        if let Some(info) = opened {
            self.send(Input::Unshare(info));
        }
        None
    }

    /// Host: the party starts without the file still being opened. When it is ready, nobody
    /// wants it any more. The file the party watches stays shared.
    fn drop_opening(&mut self) {
        if self.opening_file()
            && matches!(self.view.gate, None | Some(Gate::Lobby))
            && let Some(host) = self.host_mut()
        {
            let watched = host.media.as_ref().and_then(|media| media.shared);
            host.sharing = watched.map_or(Sharing::None, Sharing::On);
        }
    }

    /// Host: lets go of the picked file, however far it got.
    fn drop_pick(&mut self) {
        let picked = self
            .host_mut()
            .map(|host| std::mem::take(&mut host.sharing));
        if let Some(Sharing::Picked(info, _) | Sharing::On(info)) = picked {
            self.send(Input::Unshare(info));
        }
    }

    /// Host: the film closed. A file picked to come after it stays.
    fn close_film(&mut self) {
        let Some(host) = self.host_mut() else {
            return;
        };
        let Some(closed) = host.media.take() else {
            return;
        };
        host.lobby_selection = None;
        if let Some(info) = closed.shared {
            if matches!(host.sharing, Sharing::On(on) if on == info) {
                host.sharing = Sharing::None;
            }
            self.send(Input::Unshare(info));
        }
        self.send(Input::Stop);
    }

    /// The host's player opened `media` with no lobby to press Start in, so the party starts
    /// with it. Without this, friends wait in the lobby for a Start nobody can press.
    fn announce_playing(&mut self, media: PartyMedia, at: f64, link: Option<HostLink>) {
        self.set_lobby_selection(None);
        self.drop_opening();
        self.announce(media, at, link);
        self.send(Input::Start);
    }
}

/// Whether a rejoin that was put off is still wanted: not once this person left, or joined by
/// hand meanwhile.
fn waits_to_rejoin(party: Option<&Party>) -> bool {
    party.is_some_and(|party| party.view.ended() == Some(EndReason::Reconnecting))
}

/// A film to open by id once the account and its addons are ready: for a member, the host's
/// media; for debugging, `--party-play`.
pub struct PendingPlay {
    kind: Kind,
    film_id: String,
    video_id: String,
    pick: Pick,
    stage: Stage,
}

enum Stage {
    Waiting,
    Fetching { _task: Task<()> },
    Ready(Box<FilmDetails>),
}

impl AppState {
    pub(crate) fn active_party(&self) -> Option<&Party> {
        self.party
            .live
            .as_ref()
            .filter(|party| party.view.ended().is_none() || party.reconnecting())
    }

    /// The name this install shows in a party.
    fn party_name(&self, requested: Option<String>) -> String {
        if let Some(name) = requested.as_deref().and_then(display_name) {
            return name;
        }
        let stored = (|| {
            let key = Key::pref(NAME).ok()?;
            let bytes = self.services.as_ref()?.store.as_ref()?.get(&key).ok()??;
            display_name(&String::from_utf8(bytes).ok()?)
        })();
        stored.unwrap_or_else(default_name)
    }

    /// Whether this install's subtitles and audio follow the host's.
    pub fn party_sync(&self) -> PartySync {
        PartySync::load(self.services.as_ref().and_then(|s| s.store.as_deref()))
    }

    /// Keep which of the host's tracks this install follows, now and in later parties.
    pub fn set_party_sync(&mut self, sync: PartySync, cx: &mut Context<Self>) {
        sync.save(self.services.as_ref().and_then(|s| s.store.as_deref()));
        if let Some(party) = self.party.live.as_mut() {
            party.view.sync = sync;
            party.send(Input::Sync(sync));
        }
        cx.notify();
    }

    /// Host: the local player's audio and subtitle tracks, after the media was announced.
    pub fn party_tracks(&self, tracks: TrackChoice) {
        if let Some(party) = self
            .party
            .live
            .as_ref()
            .filter(|party| party.view.is_host())
        {
            party.send(Input::Tracks(tracks));
        }
    }

    /// Host a party. Whatever plays next, or plays now, is what the party watches. A party this
    /// window already hosts is kept, so its friends stay; a party it joined is left first.
    pub fn start_party(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        if self
            .party
            .live
            .as_ref()
            .is_some_and(|party| party.view.is_host() && party.view.ended().is_none())
        {
            return;
        }
        let Some(services) = self.services.clone() else {
            return;
        };
        let name = self.party_name(name);
        let settings = HostSettings::default();
        let sync = self.party_sync();
        let spawned = service::host(
            &services.runtime,
            services.store.clone(),
            name,
            settings,
            sync,
            services.reports.clone(),
        );
        let role = Role::Host {
            invite: None,
            settings,
        };
        self.attach_party(spawned, role, cx);
    }

    /// Join with an invite link. A link that is not one is refused here; anything that goes
    /// wrong later shows in the party's view.
    pub fn join_party(
        &mut self,
        invite: &str,
        name: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), InviteError> {
        let raw = invite.trim();
        let join = parse_join(invite)?;
        let Some(services) = self.services.clone() else {
            return Ok(());
        };
        let name = self.party_name(name);
        let sync = self.party_sync();
        // Joining the same party again keeps the copy and offset agreed for it, and whether
        // its sound is matched.
        // The film already open here plays on if the host still plays it.
        let kept = self
            .party
            .live
            .as_mut()
            .filter(|party| !party.view.is_host() && party.same_invite(raw))
            .and_then(Party::keep)
            .unwrap_or_default();
        let spawned = service::member(
            &services.runtime,
            services.store.clone(),
            name.clone(),
            join,
            sync,
            services.reports.clone(),
        );
        self.attach_party(spawned, Role::Member, cx);
        if let Some(party) = self.party.live.as_mut() {
            party.take_up(kept);
            let mut streaming = None;
            if let Some(guest) = party.guest_mut() {
                guest.invite = Some(raw.to_owned());
                guest.joined_as = Some(name);
                match guest.film.taking.as_mut().map(|taking| &mut taking.stage) {
                    Some(TakeStage::On(receiving)) => streaming = Some(receiving.clone()),
                    // Its setup went with the old connection.
                    Some(stage @ TakeStage::Starting(_)) => *stage = TakeStage::Offered,
                    Some(TakeStage::Offered | TakeStage::Failed) | None => {}
                }
            }
            if let Some(receiving) = streaming {
                *services.shared_file() = Some(Local::Party(receiving.media.fetch()));
                party.send(Input::Resume(receiving));
            }
        }
        // The film may still be open here, which the party must know before it names it.
        self.tell_party();
        Ok(())
    }

    /// Member: the connection dropped, so join again after a pause, the same as pressing
    /// Rejoin. The party keeps its place: the host sends the film and position on welcome.
    fn rejoin_later(&mut self, cx: &mut Context<Self>) {
        let Some(party) = self.party.live.as_mut() else {
            return;
        };
        let now = Instant::now();
        let Some(delay) = party.rejoin_after(now) else {
            return;
        };
        let Some(guest) = party.guest_mut() else {
            return;
        };
        let Some(invite) = guest.invite.clone() else {
            return;
        };
        let name = guest.joined_as.clone();
        let mut retry = guest.retry;
        retry.tries += 1;
        retry.dropped_at.get_or_insert(now);
        super::trace(|| format!("rejoin {} in {}s", retry.tries, delay.as_secs()));
        guest.rejoin = Some(cx.spawn(async move |state, cx| {
            cx.background_executor().timer(delay).await;
            let _ = state.update(cx, |state, cx| {
                if !waits_to_rejoin(state.party.live.as_ref()) {
                    return;
                }
                if state.join_party(&invite, name, cx).is_ok()
                    && let Some(guest) = state.party.live.as_mut().and_then(Party::guest_mut)
                {
                    guest.retry = retry;
                }
            });
        }));
        party.view.link = super::Link::Ended(EndReason::Reconnecting);
    }

    /// Leave, or as the host, end the party for everyone. Playback carries on.
    pub fn leave_party(&mut self, cx: &mut Context<Self>) {
        let Some(party) = self.party.live.take() else {
            return;
        };
        if !party.view.is_host()
            && let Some(host) = &self.playback.host
        {
            host.send(Command::SetSpeed(1.0));
        }
        self.drop_party_play();
        self.drop_friends_file();
        if let Some(services) = &self.services {
            services.set_lender(None);
        }
        self.show_party_health(PartyHealth::default(), cx);
        cx.notify();
    }

    /// Member: lets go of the file streamed from the host. The host's own stays its to play.
    fn drop_friends_file(&self) {
        if let Some(services) = &self.services {
            services
                .shared_file()
                .take_if(|local| matches!(local, Local::Party(_)));
        }
    }

    /// Whether `film_id` is a shared file that no longer reaches this machine.
    pub(crate) fn lost_shared_file(&self, film_id: &str) -> bool {
        share::is_shared(film_id)
            && self
                .services
                .as_ref()
                .is_some_and(|services| services.shared_file().is_none())
    }

    /// Member: whether the player open now is behind the party, once each time the host moves
    /// on to a file this person has yet to agree to.
    pub(crate) fn take_left_behind(&mut self) -> bool {
        std::mem::take(&mut self.party.left_behind)
    }

    /// Host: gets the video file at `path` ready to stream to the party's friends.
    pub(crate) fn share_party_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let limit = self
            .services
            .as_ref()
            .and_then(|services| services.settings().share_limit());
        let Some(party) = self.party.live.as_mut() else {
            return;
        };
        // The one picked before never reached the party.
        if (party.host()).is_some_and(|host| matches!(host.sharing, Sharing::Picked(..))) {
            party.drop_pick();
        }
        let Some(host) = party.host_mut() else {
            return;
        };
        host.share_asks += 1;
        host.sharing = Sharing::Opening(path.clone());
        let ask = host.share_asks;
        party.send(Input::Share {
            ask,
            path: Hidden(path),
            limit,
        });
        cx.notify();
    }

    /// Host: the picked file, once, when it is ready for the lobby to open on it.
    pub(crate) fn take_shared_pick(&mut self) -> Option<Box<PlaybackSelection>> {
        let host = self.party.live.as_mut()?.host_mut()?;
        match std::mem::take(&mut host.sharing) {
            Sharing::Picked(info, selection) => {
                host.sharing = Sharing::On(info);
                Some(selection)
            }
            other => {
                host.sharing = other;
                None
            }
        }
    }

    /// Host: whether one person may stream the shared file, for the rest of the party.
    pub(crate) fn party_allow_stream(
        &mut self,
        member_id: u32,
        allowed: bool,
        cx: &mut Context<Self>,
    ) {
        self.host_input(Input::AllowStream { member_id, allowed }, cx);
    }

    /// Member: this person agrees to stream the host's file, which tells the host where they
    /// can be reached.
    pub(crate) fn party_take_file(&mut self, cx: &mut Context<Self>) {
        let uploads = self.uploads();
        let Some(party) = self.party.live.as_mut() else {
            return;
        };
        let Some((info, take)) = party.agree() else {
            return;
        };
        party.send(Input::Take {
            info,
            take,
            uploads,
        });
        cx.spawn(async move |state, cx| {
            cx.background_executor().timer(TAKE_WITHIN).await;
            let _ = state.update(cx, |state, cx| {
                if (state.party.live.as_mut()).is_some_and(|party| party.gives_up_taking(take)) {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Member: whether this person passes shared files on to other friends.
    pub(crate) fn set_party_passes_on(&mut self, on: bool, cx: &mut Context<Self>) {
        let Some(guest) = self.party.live.as_mut().and_then(Party::guest_mut) else {
            return;
        };
        guest.passes_on = on;
        self.share_as_set();
        cx.notify();
    }

    /// Holds the file shared or passed on right now to what this person last chose in the party
    /// and in Settings.
    pub(crate) fn share_as_set(&self) {
        let uploads = self.uploads();
        let Some(party) = self.party.live.as_ref() else {
            return;
        };
        if party.view.is_host() {
            party.send(Input::ShareLimit(uploads.limit));
        } else if let Some(receiving) = party.taking().and_then(Taking::receiving) {
            receiving.media.set_uploads(uploads);
        }
    }

    fn uploads(&self) -> Uploads {
        Uploads {
            helps: (self.party.live.as_ref().and_then(Party::guest))
                .is_some_and(|guest| guest.passes_on),
            limit: self
                .services
                .as_ref()
                .and_then(|services| services.settings().share_limit()),
        }
    }

    /// Member: opens the host's file, which this person already agreed to stream.
    fn play_shared(&mut self) {
        let Some(party) = self.party.live.as_ref() else {
            return;
        };
        // Nothing would come of it until the host lets them stream again.
        let taking = party.taking().and_then(Taking::receiving);
        if taking.is_some_and(|receiving| receiving.media.revoked()) {
            return;
        }
        let (Some(media), Some(pick)) = (party.hosts_media(), party.pick()) else {
            return;
        };
        let Some(selection) = share::announced(media) else {
            return;
        };
        self.party.pending_play = Some(PendingPlay {
            kind: media.kind,
            film_id: selection.film.id.clone(),
            video_id: selection.video_id,
            pick,
            stage: Stage::Ready(Box::new(selection.film)),
        });
    }

    /// Member: the host's file as `film_id` plays it here, while the party watches it.
    pub(crate) fn shared_selection(&self, film_id: &str) -> Option<PlaybackSelection> {
        let party = self.active_party()?;
        party.taking()?.receiving()?;
        share::announced(party.hosts_media()?).filter(|selection| selection.film.id == film_id)
    }

    /// Member: how much of the film the player has loaded, so chunks it needs soonest from the
    /// host's file come first.
    pub(crate) fn party_loaded(&self, seconds: f64) {
        let taking = self.party.live.as_ref().and_then(Party::taking);
        if let Some(receiving) = taking.and_then(Taking::receiving)
            && let Ok(loaded) = Duration::try_from_secs_f64(seconds)
        {
            receiving.media.set_loaded(loaded);
        }
    }

    /// Forgets a film the party asked for and that has not opened yet.
    fn drop_party_play(&mut self) {
        if self
            .party
            .pending_play
            .as_ref()
            .is_some_and(|play| matches!(play.pick, Pick::Party { .. }))
        {
            self.party.pending_play = None;
        }
    }

    /// Host only.
    pub fn set_party_settings(&mut self, settings: HostSettings, cx: &mut Context<Self>) {
        if let Some(party) = self
            .party
            .live
            .as_ref()
            .filter(|party| party.view.is_host())
        {
            party.send(Input::Settings(settings));
            cx.notify();
        }
    }

    /// Host: let in someone who knocked with the room code.
    pub fn party_admit(&mut self, conn: ConnId, cx: &mut Context<Self>) {
        self.host_input(Input::Admit(conn), cx);
    }

    /// Host: turn a knock away.
    pub fn party_turn_away(&mut self, conn: ConnId, cx: &mut Context<Self>) {
        self.host_input(Input::TurnAway(conn), cx);
    }

    /// Host: plays on without the friends the party waits for now.
    pub fn party_play_on(&mut self, cx: &mut Context<Self>) {
        self.host_input(Input::PlayOn, cx);
    }

    /// Member: whether the party goes on without this person for the rest of the film.
    pub fn set_party_no_wait(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(party) = self
            .party
            .live
            .as_ref()
            .filter(|party| !party.view.is_host())
        {
            party.send(Input::NoWait(on));
            cx.notify();
        }
    }

    /// Host: retire the room code and get a new one. Everyone already in stays.
    pub fn party_new_code(&mut self, cx: &mut Context<Self>) {
        self.host_input(Input::NewCode, cx);
    }

    fn host_input(&mut self, input: Input, cx: &mut Context<Self>) {
        if let Some(party) = self
            .party
            .live
            .as_ref()
            .filter(|party| party.view.is_host())
        {
            party.send(input);
            cx.notify();
        }
    }

    /// The user's own play, pause or seek, while the party steers playback.
    pub fn party_action(&self, action: Action) {
        if let Some(party) = &self.party.live {
            party.send(Input::Local(action));
        }
    }

    /// What the local player just heard itself play.
    pub fn party_heard(&self, batch: SoundBatch) {
        if let Some(party) = self.party.live.as_ref().filter(|party| party.needs_sound()) {
            party.send(Input::Heard(batch));
        }
    }

    /// Member: whether this person's copy is set by how it sounds.
    pub fn set_party_matching(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(party) = self
            .party
            .live
            .as_mut()
            .filter(|party| !party.view.is_host())
        {
            if let Some(guest) = party.guest_mut() {
                guest.declined_matching = !on;
            }
            party.set_matching(on);
            cx.notify();
        }
    }

    /// Member: moves to the offset sound has found but isn't sure of yet.
    pub fn use_likely_match(&mut self, cx: &mut Context<Self>) {
        if let Some(party) = self
            .party
            .live
            .as_mut()
            .filter(|party| !party.view.is_host())
        {
            party.use_likely();
            cx.notify();
        }
    }

    /// The local player's state, on change and while playing.
    pub fn party_report(&self, state: MemberState, position: f64, duration: Option<f64>) {
        let Some(party) = &self.party.live else {
            return;
        };
        let Some(guest) = party.guest() else {
            party.send(Input::Report {
                state,
                position,
                duration,
            });
            return;
        };
        let word = (state, position, duration);
        guest.film.said.set(Some((word, Instant::now())));
        party.speak(self.party_blocked(), true);
    }

    /// How the local player's source keeps up, each time it is measured.
    pub fn party_health(&self, health: SourceHealth) {
        if let Some(party) = &self.party.live {
            party.send(Input::Health(health));
        }
    }

    /// Host: the local player opened `media` at `at` seconds. Announcing the same media again
    /// does nothing.
    pub fn party_media(&mut self, media: PartyMedia, at: f64, link: Option<HostLink>) {
        if let Some(party) = self
            .party
            .live
            .as_mut()
            .filter(|party| party.view.is_host())
        {
            party.set_lobby_selection(None);
            party.announce(media, at, link);
        }
    }

    /// Host: the link its player opens for `selection`, with the addon that gave it, for the
    /// friends who hold that addon too.
    pub(crate) fn host_link(
        &self,
        groups: &[panorama_core::addons::StreamGroup],
        source: crate::playback::selection::SourceRef,
    ) -> Option<HostLink> {
        let client = self.services.as_ref()?.addons.as_ref()?;
        let group = groups.get(source.group)?;
        let panorama_core::addons::StreamState::Ready(streams) = &group.state else {
            return None;
        };
        let source = streams.get(source.stream)?;
        let stream = serde_json::to_value(&source.stream).ok()?;
        let url = url::Url::parse(stream.get("url")?.as_str()?).ok()?;
        let descriptor = self.account.installed.iter().find(|descriptor| {
            client
                .addon_key(descriptor)
                .is_ok_and(|key| key == group.addon)
        })?;
        let addon = descriptor.as_core().transport_url.clone();
        HostLink::new(url, addon)
    }

    /// Member: tells the party which addons this install holds, so the host's offer can be
    /// answered. The links stay on this machine.
    pub(crate) fn tell_party_addons(&self) {
        let Some(party) = self
            .party
            .live
            .as_ref()
            .filter(|party| !party.view.is_host())
        else {
            return;
        };
        let addons = self
            .account
            .installed
            .iter()
            .map(|descriptor| descriptor.as_core().transport_url.clone())
            .collect();
        party.send(Input::Addons(Hidden(addons)));
    }

    /// Member: whether the window is behind another one, so loading there holds nobody.
    pub(crate) fn party_background(&self, background: bool) {
        if let Some(party) = self
            .party
            .live
            .as_ref()
            .filter(|party| !party.view.is_host())
        {
            party.send(Input::Background(background));
        }
    }

    /// Host: the player itself opened `media`, so the party plays it now.
    pub fn party_media_playing(&mut self, media: PartyMedia, at: f64, link: Option<HostLink>) {
        if let Some(party) = self
            .party
            .live
            .as_mut()
            .filter(|party| party.view.is_host())
        {
            party.announce_playing(media, at, link);
        }
    }

    /// Host: leave the lobby. The party plays once everyone is ready, or after the host's
    /// wait runs out.
    pub fn party_start(&mut self, anyway: bool) {
        if let Some(party) = self
            .party
            .live
            .as_mut()
            .filter(|party| party.view.is_host())
        {
            party.drop_opening();
            party.send(if anyway {
                Input::StartAnyway
            } else {
                Input::Start
            });
        }
    }

    /// Member: the host closed the film, and the party waits in the lobby for the next one.
    pub fn party_stopped(&self) -> bool {
        self.party.live.as_ref().is_some_and(|party| {
            !party.view.is_host()
                && party.view.ended().is_none()
                && party.media().is_none()
                && party.view.gate == Some(Gate::Lobby)
        })
    }

    /// Host: the lobby closed for something else, so nothing picked for it counts any more.
    /// Friends close their film and wait, and the next announced film reaches them even when
    /// it is the same one.
    pub fn party_stop(&mut self) {
        if let Some(party) = self
            .party
            .live
            .as_mut()
            .filter(|party| party.view.is_host())
        {
            party.close_film();
            party.drop_pick();
        }
    }

    /// Host: the player closed on `film_id`, which ends it for everyone unless the party has
    /// already moved on to something else.
    pub fn party_closed_film(&mut self, film_id: &str) {
        if let Some(party) = self
            .party
            .live
            .as_mut()
            .filter(|party| party.view.is_host())
            && party.media().is_some_and(|media| media.film_id == film_id)
        {
            party.close_film();
        }
    }

    /// Member: the player closed on `film_id`, so this person is away and holds nothing up. A
    /// last report of buffering would otherwise make everyone wait for a player that is gone.
    /// When the party has moved to another film, this player's report no longer applies.
    pub fn party_left_film(&self, film_id: &str, position: f64, duration: Option<f64>) {
        let current = self.party.live.as_ref().is_some_and(|party| {
            !party.view.is_host() && party.media().is_some_and(|media| media.film_id == film_id)
        });
        if current {
            self.party_report(MemberState::Away, position, duration);
        }
    }

    /// Member: the live party's media, when it is this film or episode. A copy opened for
    /// anything else is this person's own business.
    pub fn guest_media(&self, film_id: &str, video_id: &str) -> Option<&PartyMedia> {
        self.active_party()?
            .hosts_media()
            .filter(|media| media.film_id == film_id && media.video_id == video_id)
    }

    /// Member: how `video_id` must be found while the party watches it, whoever asks.
    pub(crate) fn guest_pick(&self, film_id: &str, video_id: &str) -> Option<Pick> {
        self.guest_media(film_id, video_id)?;
        self.party.live.as_ref()?.pick()
    }

    /// Member: the release to go on with when the party moved on to `video_id`.
    pub(crate) fn carried_release(&self, film_id: &str, video_id: &str) -> Option<String> {
        self.guest_media(film_id, video_id)?;
        let party = self.party.live.as_ref()?;
        party.carries(film_id, video_id).map(str::to_owned)
    }

    /// Member: this person chose `mine` for what the host plays.
    pub fn party_accept(&mut self, mine: ReleaseMetadata, cx: &mut Context<Self>) {
        if let Some(party) = self.party.live.as_mut() {
            party.accept(mine);
            cx.notify();
        }
    }

    /// Member: the copy that just opened here.
    /// `release` is its addon's name for the release, which the next episode goes on with.
    pub fn party_playing(
        &mut self,
        mine: Option<ReleaseMetadata>,
        release: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(party) = self.party.live.as_mut() {
            party.plays(mine);
            party.keep_release(release);
            cx.notify();
        }
    }

    /// Member: sets this person's copy apart from the host's. Nobody else moves.
    pub fn set_party_offset(&mut self, offset: TimelineOffset, cx: &mut Context<Self>) {
        let Some(party) = self
            .party
            .live
            .as_mut()
            .filter(|party| party.copy().is_some())
        else {
            return;
        };
        if let Some(copy) = party.copy_mut() {
            copy.offset = offset;
            copy.by_hand = true;
            copy.before_likely = None;
        }
        party.send(Input::Offset(offset));
        cx.notify();
    }

    /// Member: the player opened a new file, so the party's timeline applies again. While the
    /// host's next film is still being looked up here, the file is the one before it.
    pub fn party_reopened(&self) {
        if self.playback.selection.is_none() || self.party.pending_play.is_some() {
            return;
        }
        if let Some(party) = &self.party.live {
            if let Some(guest) = party.guest() {
                guest.film.reopened();
            }
            party.send(Input::Reopened);
        }
    }

    /// Member: what stops the party's film playing here, if anything.
    pub fn party_blocked(&self) -> Option<Blocked> {
        let party = self
            .party
            .live
            .as_ref()
            .filter(|party| !party.view.is_host() && party.view.ended().is_none())?;
        // The host's own file needs no account and no addons.
        let film = &party.guest()?.film;
        if let Some(taking) = &film.taking {
            return taking.blocked(film.source_failed);
        }
        let session = self.services.as_ref().is_some_and(|s| s.session.is_some());
        Blocked::of(
            &self.account.status,
            !session || self.account.known,
            session && !panorama_core::addons::offers_streams(&self.account.installed),
            film.lookup_failed,
        )
        .or_else(|| {
            let media = party.hosts_media()?;
            let launch = self.playback.launch.as_ref()?;
            launch
                .choice_for(&media.film_id, &media.video_id)
                .map(|_| Blocked::ChooseSource)
        })
        .or(film.source_failed.then_some(Blocked::SourceFailed))
    }

    /// Member: whether the lobby must open over what is on screen, `at_file` being whether that
    /// is the player of the host's file.
    pub(crate) fn party_needs_lobby(&self, at_file: bool) -> bool {
        let party = self.party.live.as_ref().filter(|_| at_file);
        let player = party.map(|party| {
            let said = party.guest().and_then(|guest| guest.film.said.get());
            said.map_or(MemberState::Loading, |((state, ..), _)| state)
        });
        self.party_blocked()
            .is_some_and(|blocked| blocked.needs_lobby(player))
    }

    /// Member: whether the player's current source has failed, and why when the source
    /// lookup knows.
    pub fn set_party_source_failed(
        &mut self,
        failed: bool,
        trouble: Option<(Problem, Option<String>)>,
        cx: &mut Context<Self>,
    ) {
        let trouble = trouble.filter(|_| failed);
        if let Some(guest) = self.party.live.as_mut().and_then(Party::guest_mut)
            && (guest.film.source_failed != failed || guest.film.trouble != trouble)
        {
            guest.film.source_failed = failed;
            guest.film.trouble = trouble;
            cx.notify();
        }
    }

    /// Member: what the lobby tells this person stops the film, naming the addon when the
    /// source lookup knows which one failed.
    pub fn party_blocked_line(&self) -> Option<String> {
        let blocked = self.party_blocked()?;
        let film = &self.party.live.as_ref()?.guest()?.film;
        let (trouble, media) = (film.trouble.as_ref(), film.media.as_ref());
        let episode = media.is_some_and(|media| media.video_id != media.film_id);
        Some(blocked.line(trouble, episode))
    }

    /// Member: keeps the host's roster honest about whether this person can play.
    pub fn tell_party(&mut self) {
        let blocked = self.party_blocked();
        let Some(party) = (self.party.live.as_mut()).filter(|party| party.view.ended().is_none())
        else {
            return;
        };
        party.speak(blocked, false);
        let allowed_again = (party.guest_mut())
            .and_then(|guest| guest.film.taking.as_mut())
            .is_some_and(|taking| {
                let stopped = blocked == Some(Blocked::Stopped);
                let before = std::mem::replace(&mut taking.stopped, stopped);
                before && !stopped && taking.receiving().is_some()
            });
        // The player closed when the host stopped it.
        if allowed_again {
            self.play_shared();
        }
    }

    /// Member: looks the party's film up again.
    pub fn retry_party_film(&mut self, cx: &mut Context<Self>) {
        let Some(party) = self.party.live.as_mut() else {
            return;
        };
        let me = party.view.me;
        let Some(film) = party.guest_mut().map(|guest| &mut guest.film) else {
            return;
        };
        film.lookup_failed = false;
        film.source_failed = false;
        film.trouble = None;
        if let Some(taking) = &film.taking {
            match &taking.stage {
                TakeStage::Offered | TakeStage::Starting(_) => {}
                TakeStage::Failed => self.party_take_file(cx),
                TakeStage::On(receiving) => {
                    if let Some(me) = me {
                        receiving.retry(me);
                    }
                    self.play_shared();
                }
            }
            cx.notify();
            return;
        }
        if let (Some(media), Some(pick)) = (party.media().cloned(), party.pick()) {
            self.play_by_id(media.kind, media.film_id, media.video_id, pick);
        }
        cx.notify();
    }

    /// Open a film by id once the account is ready, starting with `pick`'s source.
    pub fn play_by_id(&mut self, kind: Kind, film_id: String, video_id: String, pick: Pick) {
        self.party.pending_play = Some(PendingPlay {
            kind,
            film_id,
            video_id,
            pick,
            stage: Stage::Waiting,
        });
    }

    /// Moves a pending play along; hands back the film, video and pick once its details are
    /// in, for the shell to launch and navigate.
    pub fn take_ready_play(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(FilmDetails, String, Pick)> {
        let ready = matches!(self.account.status, Account::SignedIn(_))
            && !self.account.installed.is_empty();
        let play = self.party.pending_play.as_mut()?;
        match &play.stage {
            Stage::Waiting if ready => {
                let services = self.services.clone()?;
                let (job, mut receiver) =
                    services.details_as(Priority::Selected, play.kind, play.film_id.clone());
                let film_id = play.film_id.clone();
                play.stage = Stage::Fetching {
                    _task: cx.spawn(async move |state, cx| {
                        let _job = job;
                        let found = receiver.next().await.and_then(|event| match event {
                            ResourceEvent::CacheHit(details) | ResourceEvent::Fresh(details) => {
                                Some(details)
                            }
                            ResourceEvent::Failed(_) => None,
                        });
                        if let Some(details) = found {
                            let _ = state.update(cx, |state, cx| {
                                if let Some(play) = state
                                    .party
                                    .pending_play
                                    .as_mut()
                                    .filter(|play| play.film_id == film_id)
                                {
                                    play.stage = Stage::Ready(Box::new(details));
                                    cx.notify();
                                }
                            });
                            return;
                        }
                        super::trace(|| "pending play details failed".into());
                        let _ = state.update(cx, |state, cx| {
                            state.party.pending_play = None;
                            let guest = state.party.live.as_mut().and_then(Party::guest_mut);
                            if let Some(guest) = guest {
                                guest.film.lookup_failed = true;
                            }
                            cx.notify();
                        });
                    }),
                };
                None
            }
            Stage::Ready(_) => {
                let play = self.party.pending_play.take()?;
                let Stage::Ready(film) = play.stage else {
                    return None;
                };
                Some((*film, play.video_id, play.pick))
            }
            Stage::Waiting | Stage::Fetching { .. } => None,
        }
    }

    fn attach_party(&mut self, spawned: service::Spawned, role: Role, cx: &mut Context<Self>) {
        self.leave_party(cx);
        self.cancel_preload();
        if let Some(services) = &self.services {
            services.set_lender(super::lent::Lender::attached(&role, &spawned.inputs));
        }
        let mut events = spawned.events;
        let task = cx.spawn(async move |state, cx| {
            while let Some(event) = events.next().await {
                if state
                    .update(cx, |state, cx| state.party_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        self.party.live = Some(Party::new(
            PartyView::new(role, super::Link::Starting),
            spawned.inputs,
            Some(spawned.task),
            task,
        ));
        self.tell_party_addons();
        cx.notify();
    }

    /// Shown by the player's People list alone, so nothing else is told of it.
    pub(crate) fn show_party_health(&self, heard: PartyHealth, cx: &mut Context<Self>) {
        self.party.health.update(cx, |health, cx| {
            if *health != heard {
                *health = heard;
                cx.notify();
            }
        });
    }

    fn party_event(&mut self, event: Event, cx: &mut Context<Self>) {
        if let Event::Health(heard) = event {
            if self.party.live.is_some() {
                self.show_party_health(PartyHealth(heard), cx);
            }
            return;
        }
        let uploads = self.uploads();
        let Some(party) = self.party.live.as_mut() else {
            return;
        };
        match event {
            Event::Health(_) => {}
            Event::View(view) => {
                let ended = view.ended().is_some();
                if view.link == super::Link::Live
                    && let Some(guest) = party.guest_mut()
                {
                    guest.retry = Default::default();
                }
                party.show(view);
                if ended {
                    self.drop_party_play();
                    self.rejoin_later(cx);
                    if self.active_party().is_none() {
                        self.drop_friends_file();
                    }
                }
            }
            Event::Player(command) => {
                if let Some(host) = &self.playback.host {
                    host.send(command);
                }
            }
            Event::Tracks(tracks) => {
                if let Some(guest) = party.guest_mut() {
                    guest.film.host_tracks = Some(tracks);
                }
            }
            Event::Claimed => {
                if let Some(guest) = party.guest_mut() {
                    guest.film.host_source.expected = true;
                }
            }
            Event::Link(link) => {
                if link.borrowed
                    && let Some(services) = &self.services
                {
                    let party = party.inputs.downgrade();
                    services.set_lender(Some(super::lent::Lender(party)));
                }
                if let Some(guest) = party.guest_mut() {
                    let source = &mut guest.film.host_source;
                    if link.borrowed {
                        source.lent = Some(link);
                    } else {
                        source.own = Some(link);
                    }
                }
            }
            Event::NotLent => {
                if let Some(guest) = party.guest_mut() {
                    guest.film.host_source.lent = None;
                }
                if let Some(services) = &self.services {
                    services.set_lender(None);
                }
            }
            Event::Pass(link) => {
                if let Some(guest) = party.guest_mut() {
                    // Rejoins use the full invite, so a dropped connection never knocks again.
                    if guest.came_by.is_none() {
                        guest.came_by = guest.invite.take();
                    }
                    guest.invite = Some(link.as_str().to_owned());
                }
            }
            Event::Stop => {
                if let Some(guest) = party.guest_mut() {
                    guest.moves_to(None);
                }
                self.drop_party_play();
                self.drop_friends_file();
            }
            Event::Shared(ask, shared) => {
                let Some(path) = party.opened_file(ask, shared.ok(), uploads.limit) else {
                    return;
                };
                let (file_name, title) = share::names(&path);
                let sharing = match shared {
                    Ok(info) => match share::selection(info, &title, &file_name) {
                        Some(selection) => {
                            if let Some(services) = &self.services {
                                *services.shared_file() = Some(Local::File { info, path });
                            }
                            Sharing::Picked(info, Box::new(selection))
                        }
                        None => Sharing::None,
                    },
                    Err(error) => Sharing::Failed(error),
                };
                if let Some(host) = party.host_mut() {
                    host.sharing = sharing;
                }
            }
            Event::Taken(info, take, taken) => {
                let taking = (party.guest_mut()).and_then(|guest| guest.film.taking.as_mut());
                let Some(taking) = taking.filter(|taking| taking.awaits(info, take)) else {
                    return;
                };
                taking.stage = match taken {
                    Ok(receiving) => {
                        // They may have changed their mind while it was connecting.
                        receiving.media.set_uploads(uploads);
                        if let Some(services) = &self.services {
                            *services.shared_file() = Some(Local::Party(receiving.media.fetch()));
                        }
                        TakeStage::On(receiving)
                    }
                    Err(_) => TakeStage::Failed,
                };
                if taking.receiving().is_some() {
                    self.play_shared();
                }
            }
            // What stops this person is read from the stream itself.
            Event::Streaming => {}
            Event::Load(media) => {
                let no_wait = party.guest_mut().and_then(|guest| guest.no_wait.take());
                if no_wait == Some((media.film_id.clone(), media.video_id.clone())) {
                    party.send(Input::NoWait(true));
                }
                if party.take_resume(&media)
                    && self.playback.shell.is_some()
                    && self.playback.selection.as_ref().is_some_and(|playing| {
                        playing.film.id == media.film_id && playing.video_id == media.video_id
                    })
                {
                    party.resume(media);
                    cx.notify();
                    return;
                }
                let switched = super::switched_source(party.media(), &media);
                let Some(guest) = party.guest_mut() else {
                    return;
                };
                guest.switches += u32::from(switched);
                let streamed = guest.film.taking.as_ref().map(|taking| taking.info);
                guest.moves_to(Some(media.clone()));
                if streamed != media.shared {
                    self.drop_friends_file();
                }
                let Some(party) = self.party.live.as_ref() else {
                    return;
                };
                if let Some(taking) = party.taking() {
                    if taking.receiving().is_some() {
                        self.play_shared();
                    } else {
                        // What the party watched before must not open over the question, nor
                        // follow the host's controls for this file.
                        self.drop_party_play();
                        self.party.left_behind = true;
                    }
                } else if let Some(pick) = party.pick() {
                    self.play_by_id(media.kind, media.film_id, media.video_id, pick);
                }
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::super::seat::{FilmSession, HostSource, Outbound, Retry, Word};
    use super::*;
    use crate::party::{Link, PartyView};
    use panorama_core::party::{
        HostInput, HostSession, PartyRelease,
        media::FileError,
        transport::{PartySecret, TransportError},
    };

    fn media() -> PartyMedia {
        PartyMedia {
            film_id: "tt1".into(),
            kind: Kind::Movie,
            video_id: "tt1".into(),
            title: "Film".into(),
            release: PartyRelease {
                cached: None,
                addon: "com.host.addon".into(),
                torrent: None,
                label: "Film 1080p".into(),
                binge_group: None,
                file_name: None,
                file_size: None,
            },
            shared: None,
        }
    }

    fn guest_of(party: &mut Party) -> &mut GuestSeat {
        party.guest_mut().expect("a friend")
    }

    fn host_of(party: &mut Party) -> &mut HostSeat {
        party.host_mut().expect("a host")
    }

    fn joined() -> (Party, tokio::sync::mpsc::UnboundedReceiver<Input>) {
        let (inputs, received) = tokio::sync::mpsc::unbounded_channel();
        let view = PartyView::new(Role::Member, Link::Live);
        (Party::new(view, inputs, None, Task::ready(())), received)
    }

    fn hosting() -> (Party, tokio::sync::mpsc::UnboundedReceiver<Input>) {
        let (inputs, received) = tokio::sync::mpsc::unbounded_channel();
        let role = Role::Host {
            invite: None,
            settings: HostSettings::default(),
        };
        let view = PartyView::new(role, Link::Live);
        (Party::new(view, inputs, None, Task::ready(())), received)
    }

    #[test]
    fn a_release_carries_to_the_shows_next_episode_only() {
        let (mut party, _received) = joined();
        let episode = |id: &str| PartyMedia {
            kind: Kind::Series,
            video_id: id.into(),
            ..media()
        };
        guest_of(&mut party).film.media = Some(episode("tt1:1:1"));
        party.keep_release(Some("mine|1080p".into()));
        assert_eq!(party.carries("tt1", "tt1:1:2"), Some("mine|1080p"));
        assert_eq!(party.carries("tt1", "tt1:1:1"), None, "asked about again");
        assert_eq!(party.carries("tt2", "tt2:1:1"), None, "another show");
        guest_of(&mut party).film.media = Some(media());
        party.keep_release(Some("mine|1080p".into()));
        assert_eq!(party.carries("tt1", "tt1:1:2"), None, "a film");
    }

    #[test]
    fn a_rejoin_keeps_the_release_and_a_new_party_has_none() {
        let (mut before, _received) = joined();
        guest_of(&mut before).film.media = Some(PartyMedia {
            kind: Kind::Series,
            video_id: "tt1:1:1".into(),
            ..media()
        });
        before.keep_release(Some("mine|1080p".into()));
        let (mut rejoined, _received) = joined();
        rejoined.take_up(before.keep().unwrap());
        assert_eq!(rejoined.carries("tt1", "tt1:1:2"), Some("mine|1080p"));
        let (mut other, _received) = joined();
        other.take_up(Default::default());
        assert_eq!(other.carries("tt1", "tt1:1:2"), None);
    }

    #[test]
    fn a_hosts_pick_counts_as_in_the_lobby_from_the_moment_the_party_starts() {
        let (mut party, _received) = hosting();
        let picked = media();
        party.announce(picked.clone(), 0., None);
        let pick = |party: &Party| party.in_lobby_with(&picked.film_id, &picked.video_id);
        assert_eq!(party.view.gate, None, "the service has yet to say");
        assert!(pick(&party));
        party.view.gate = Some(Gate::Lobby);
        assert!(pick(&party));
        party.view.gate = Some(Gate::Ready);
        assert!(!pick(&party), "started");
        party.view.gate = Some(Gate::Lobby);
        assert!(!party.in_lobby_with(&picked.film_id, "another episode"));
    }

    fn gate_after(mut received: tokio::sync::mpsc::UnboundedReceiver<Input>) -> Gate {
        let secret = PartySecret::generate().unwrap();
        let mut session = HostSession::new("Host".into(), secret, HostSettings::default());
        while let Ok(input) = received.try_recv() {
            match input {
                Input::Media { media, at, link } => {
                    session.handle(1_000, HostInput::SetMedia { media, at, link });
                }
                Input::Start => {
                    session.handle(1_000, HostInput::Start);
                }
                other => panic!("unexpected input {other:?}"),
            }
        }
        session.gate()
    }

    fn member_watching(film: &str) -> Party {
        let (mut party, _) = joined();
        guest_of(&mut party).film.media = Some(PartyMedia {
            film_id: film.into(),
            video_id: film.into(),
            ..media()
        });
        party
    }

    #[tokio::test]
    async fn shutdown_closes_the_input_before_waiting_for_the_goodbye() {
        let (mut party, mut received) = hosting();
        let (sent, goodbye) = tokio::sync::oneshot::channel();
        party.service = Some(tokio::spawn(async move {
            assert!(received.recv().await.is_none());
            sent.send(()).unwrap();
        }));
        let task = party.shutdown().unwrap();
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        assert!(goodbye.await.is_ok());
    }

    #[test]
    fn a_friend_is_told_the_one_thing_stopping_them() {
        let signed_in = Account::SignedIn("a@b.c".into());
        assert_eq!(
            Blocked::of(&Account::SignedOut, true, true, false),
            Some(Blocked::SignedOut)
        );
        assert_eq!(Blocked::of(&Account::SignedOut, false, true, false), None);
        assert_eq!(
            Blocked::of(&Account::Authenticating, true, true, false),
            None
        );
        assert_eq!(
            Blocked::of(&signed_in, true, true, false),
            Some(Blocked::NoAddons)
        );
        assert_eq!(Blocked::of(&signed_in, true, false, false), None);
        assert_eq!(
            Blocked::of(&signed_in, true, false, true),
            Some(Blocked::FilmNotFound)
        );
    }

    #[test]
    fn a_friend_reads_which_addon_failed_and_the_host_only_why() {
        let blocked = (Problem::Unreachable, Some("AIOStreams".to_owned()));
        assert_eq!(
            Blocked::SourceFailed.line(Some(&blocked), false),
            "Couldn't connect to AIOStreams. This network may be blocking it."
        );
        assert_eq!(
            Blocked::SourceFailed.problem(Some(&blocked)),
            Some(Problem::Unreachable)
        );
        // A source that was found but won't play has no lookup reason.
        assert_eq!(
            Blocked::SourceFailed.line(None, false),
            "Your copy of this film won't play"
        );
        assert_eq!(
            Blocked::SourceFailed.line(None, true),
            "Your copy of this episode won't play"
        );
        assert_eq!(Blocked::SourceFailed.problem(None), Some(Problem::WontPlay));
        assert_eq!(
            Blocked::NoAddons.problem(Some(&blocked)),
            Some(Problem::NoAddons)
        );
    }

    fn says(party: &Party, word: Word) {
        let film = &party.guest().unwrap().film;
        film.said.set(Some((word, Instant::now())));
    }

    const LOADING: Word = (MemberState::Loading, 0.0, None);
    const FAILED: Word = (MemberState::Failed, 0.0, None);

    fn heard(party: &Party, blocked: Option<Blocked>) -> Option<Word> {
        party.guest().unwrap().film.outbound(blocked).report
    }

    #[test]
    fn what_the_party_hears_follows_what_stops_a_friend_and_what_their_player_says() {
        let party = member_watching("tt1");
        assert_eq!(heard(&party, None), None, "nothing to say yet");
        let ready = (MemberState::Ready, 42.0, Some(7_200.0));
        says(&party, ready);
        assert_eq!(heard(&party, None), Some(ready));
        assert_eq!(heard(&party, Some(Blocked::SourceFailed)), Some(FAILED));
        assert_eq!(heard(&party, Some(Blocked::FilmNotFound)), Some(FAILED));
        assert_eq!(
            heard(&party, Some(Blocked::ChooseSource)),
            Some(LOADING),
            "still choosing is not a failure"
        );
        let away = (MemberState::Away, 42.0, None);
        says(&party, away);
        for blocked in [
            Blocked::SourceFailed,
            Blocked::ChooseSource,
            Blocked::Offer,
            Blocked::NoAddons,
        ] {
            assert_eq!(heard(&party, Some(blocked)), Some(away), "{blocked:?}");
        }
    }

    /// What a friend sends the party, in words.
    fn sent(received: &mut tokio::sync::mpsc::UnboundedReceiver<Input>) -> Vec<String> {
        std::iter::from_fn(|| received.try_recv().ok())
            .map(|input| match input {
                Input::Problem(problem) => format!("problem {problem:?}"),
                Input::Detour => "detour".into(),
                Input::Report { state, .. } => format!("{state:?}"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn the_party_hears_only_what_changed() {
        let (party, mut received) = guest();
        party.speak(None, false);
        assert_eq!(sent(&mut received), ["problem None"]);
        party.speak(None, false);
        assert!(sent(&mut received).is_empty());

        party.speak(Some(Blocked::ChooseSource), false);
        assert_eq!(sent(&mut received), ["detour", "Loading"]);
        party.speak(Some(Blocked::ChooseSource), false);
        assert!(sent(&mut received).is_empty());
        party.speak(Some(Blocked::NoAddons), false);
        assert_eq!(sent(&mut received), ["problem Some(NoAddons)", "Failed"]);
        party.speak(None, false);
        assert_eq!(sent(&mut received), ["problem None", "Loading"], "no word");

        says(&party, (MemberState::Playing, 1.0, None));
        party.speak(None, true);
        party.speak(None, true);
        assert_eq!(sent(&mut received), ["Playing", "Playing"], "its own word");
        party.speak(None, false);
        assert!(sent(&mut received).is_empty());

        // The player opened another file: nothing it said before is news about that one.
        party.guest().unwrap().film.reopened();
        party.speak(None, false);
        assert!(sent(&mut received).is_empty());
        party.speak(Some(Blocked::SourceFailed), false);
        assert_eq!(sent(&mut received), ["problem Some(WontPlay)", "Failed"]);
    }

    /// Every field of a film's session, so a new one fails to compile here until it is checked.
    fn untouched(film: &FilmSession) -> bool {
        let FilmSession {
            media: _,
            opening_copy,
            host_tracks,
            lookup_failed,
            source_failed,
            trouble,
            host_source:
                HostSource {
                    expected,
                    own,
                    lent,
                },
            taking,
            said,
            told,
        } = film;
        !opening_copy
            && host_tracks.is_none()
            && !lookup_failed
            && !source_failed
            && trouble.is_none()
            && !expected
            && own.is_none()
            && lent.is_none()
            && (taking.as_ref())
                .is_none_or(|taking| matches!(taking.stage, TakeStage::Offered) && !taking.stopped)
            && said.get().is_none()
            && told.get().is_none()
    }

    #[test]
    fn whatever_the_host_moves_to_nothing_of_the_film_before_is_left() {
        let (info, _) = share::preview().unwrap();
        let other = serde_json::json!({ "generation": 9, "size": 5_000_000 });
        let other: SharedInfo = serde_json::from_value(other).unwrap();
        let episode = |id: &str| PartyMedia {
            kind: Kind::Series,
            video_id: id.into(),
            ..media()
        };
        let film = |id: &str| PartyMedia {
            film_id: id.into(),
            video_id: id.into(),
            ..media()
        };
        let mut source = media();
        source.release.label = "Film 2160p".into();
        let changes = [
            ("another film", media(), Some(film("tt2"))),
            (
                "the next episode",
                episode("tt1:1:1"),
                Some(episode("tt1:1:2")),
            ),
            ("another source", media(), Some(source)),
            ("the same film again", media(), Some(media())),
            ("a shared file", media(), Some(shared_media(info))),
            ("back to a catalog film", shared_media(info), Some(media())),
            (
                "another shared file",
                shared_media(info),
                Some(shared_media(other)),
            ),
            ("nothing", media(), None),
        ];
        let link = || panorama_core::party::SharedLink {
            url: "https://cdn.example/film.mkv".parse().unwrap(),
            borrowed: true,
        };
        for (what, before, next) in changes {
            let (mut party, _received) = joined();
            let guest = guest_of(&mut party);
            guest.film = FilmSession {
                taking: before.shared.map(|info| Taking {
                    info,
                    stage: TakeStage::Failed,
                    stopped: true,
                }),
                media: Some(before.clone()),
                opening_copy: true,
                host_tracks: Some(TrackChoice {
                    audio: None,
                    subtitle: None,
                }),
                lookup_failed: true,
                source_failed: true,
                trouble: Some((Problem::Unreachable, None)),
                host_source: HostSource {
                    expected: true,
                    own: Some(link()),
                    lent: Some(link()),
                },
                said: std::cell::Cell::new(Some((LOADING, Instant::now()))),
                told: std::cell::Cell::new(Some(Outbound {
                    problem: None,
                    choosing: true,
                    report: Some(FAILED),
                })),
            };
            guest.resume = Some(before);
            guest.last_release = Some(("tt1".into(), "tt1:1:1".into(), "mine|1080p".into()));
            guest.moves_to(next.clone());
            assert!(untouched(&guest.film), "{what}");
            assert_eq!(guest.film.media, next, "{what}");
            let offered = guest.film.taking.as_ref().map(|taking| taking.info);
            assert_eq!(offered, next.and_then(|media| media.shared), "{what}");
            assert!(guest.resume.is_none(), "{what}");
            assert!(guest.last_release.is_some(), "{what}: not about one film");
        }
    }

    #[test]
    fn asking_not_to_be_waited_for_ends_when_the_host_closes_the_film() {
        for next in [None, Some(media())] {
            let (mut party, _received) = joined();
            let guest = guest_of(&mut party);
            guest.no_wait = Some(("tt1".into(), "tt1".into()));
            guest.moves_to(next);
            assert_eq!(guest.no_wait, None);
        }
    }

    #[test]
    fn a_file_already_agreed_to_is_not_asked_about_twice() {
        let mut party = offered();
        let (_, take) = party.agree().unwrap();
        let media = party.media().cloned();
        guest_of(&mut party).moves_to(media);
        let stage = &party.taking().unwrap().stage;
        assert!(matches!(stage, TakeStage::Starting(now) if *now == take));
    }

    #[test]
    fn a_film_that_stayed_open_goes_on_from_where_it_is() {
        let (mut party, _received) = guest();
        says(&party, (MemberState::Paused, 42.0, Some(7_200.0)));
        guest_of(&mut party).film.source_failed = true;
        let (mut back, mut received) = joined();
        back.take_up(party.keep().unwrap());
        assert_eq!(back.media(), None, "until the host names it");
        assert!(!back.guest().unwrap().film.source_failed);
        back.speak(None, false);
        assert_eq!(sent(&mut received), ["problem None", "Paused"]);
        assert!(back.take_resume(&media()));
        back.resume(media());
        let resumed = std::iter::from_fn(|| received.try_recv().ok()).any(|input| {
            matches!(input, Input::Resumed { state: MemberState::Paused, position, .. }
                if position == 42.0)
        });
        assert!(resumed);
        back.speak(None, false);
        assert!(sent(&mut received).is_empty(), "and is not told twice");
    }

    fn offered() -> Party {
        let (info, selection) = share::preview().unwrap();
        let mut party = member_watching(&selection.film.id);
        let media = guest_of(&mut party).film.media.as_mut().unwrap();
        media.shared = Some(info);
        party.preview_shared(info);
        party
    }

    #[test]
    fn a_shared_file_waits_for_a_yes_and_nothing_else() {
        let mut party = offered();
        let blocked = |party: &Party| party.taking().unwrap().blocked(false);
        assert_eq!(blocked(&party), Some(Blocked::Offer));
        assert_eq!(Blocked::Offer.problem(None), None, "deciding is no failure");
        assert_eq!(heard(&party, Some(Blocked::Offer)), Some(LOADING));
        guest_of(&mut party).film.taking.as_mut().unwrap().stage = TakeStage::Starting(1);
        assert_eq!(blocked(&party), None);
        guest_of(&mut party).film.taking.as_mut().unwrap().stage = TakeStage::Failed;
        assert_eq!(blocked(&party), Some(Blocked::NoDirect));
        assert_eq!(Blocked::NoDirect.problem(None), Some(Problem::NoDirect));
    }

    #[test]
    fn agreeing_to_a_file_that_never_comes_ends_with_a_way_to_try_again() {
        let mut party = offered();
        let (_, first) = party.agree().unwrap();
        assert!(party.agree().is_none(), "one press is enough");
        assert!(party.gives_up_taking(first));
        let blocked = |party: &Party| party.taking().unwrap().blocked(false);
        assert_eq!(blocked(&party), Some(Blocked::NoDirect));

        let (_, second) = party.agree().unwrap();
        assert!(!party.gives_up_taking(first), "that was the try before");
        let taking = party.taking().unwrap();
        assert!(!taking.awaits(taking.info, first) && taking.awaits(taking.info, second));
        assert_eq!(blocked(&party), None);
        guest_of(&mut party).film.taking = None;
        assert!(!party.gives_up_taking(second), "the host moved on");

        let mut next = offered();
        next.agree().unwrap();
        for earlier in [first, second] {
            assert!(!next.gives_up_taking(earlier), "that was the party before");
        }
    }

    #[test]
    fn a_player_left_with_what_it_loaded_never_speaks_for_a_friend_who_is_stopped() {
        let party = offered();
        for blocked in [Blocked::Stopped, Blocked::NoDirect, Blocked::FileFailed] {
            for state in [MemberState::Playing, MemberState::Buffering] {
                says(&party, (state, 42.0, None));
                assert_eq!(heard(&party, Some(blocked)), Some(FAILED), "{blocked:?}");
            }
        }
        let said = (MemberState::Buffering, 42.0, Some(7_200.0));
        says(&party, said);
        assert_eq!(heard(&party, None), Some(said));
        assert_eq!(heard(&party, Some(Blocked::NoAddons)), Some(said));
    }

    #[test]
    fn what_stops_the_hosts_file_shows_over_a_player_that_only_waits() {
        for blocked in [Blocked::NoDirect, Blocked::FileFailed] {
            for waits in [
                MemberState::Loading,
                MemberState::Buffering,
                MemberState::Failed,
            ] {
                assert!(blocked.needs_lobby(Some(waits)), "{blocked:?} {waits:?}");
            }
            for state in [MemberState::Playing, MemberState::Paused] {
                assert!(!blocked.needs_lobby(Some(state)), "{blocked:?} {state:?}");
            }
            assert!(!blocked.needs_lobby(None), "they are looking elsewhere");
        }
        for blocked in [Blocked::Offer, Blocked::Stopped] {
            assert!(blocked.needs_lobby(None) && blocked.needs_lobby(Some(MemberState::Playing)));
        }
        assert!(!Blocked::SourceFailed.needs_lobby(Some(MemberState::Failed)));
    }

    #[test]
    fn nobody_passes_a_file_on_unasked() {
        let mut party = offered();
        assert_eq!(party.passes_on(), Some(false));
        guest_of(&mut party).film.taking = None;
        assert_eq!(party.passes_on(), None, "nothing to pass on");
    }

    #[test]
    fn a_shared_file_opens_whatever_its_release_says() {
        let mut party = offered();
        let mine = ReleaseMetadata::from(&media().release);
        assert!(party.may_play(&mine));
        guest_of(&mut party).film.media.as_mut().unwrap().shared = None;
        guest_of(&mut party)
            .film
            .media
            .as_mut()
            .unwrap()
            .release
            .label = "Another film".into();
        assert!(!party.may_play(&mine));
    }

    #[test]
    fn a_hosts_file_is_announced_as_shared_until_the_party_moves_on() {
        let (mut party, _received) = hosting();
        let (info, selection) = share::preview().unwrap();
        host_of(&mut party).sharing = Sharing::On(info);
        assert_eq!(party.shares(&selection.film.id), Some(info));
        assert_eq!(party.shares("tt1"), None);
        party.announce(
            PartyMedia {
                film_id: selection.film.id.clone(),
                shared: Some(info),
                ..media()
            },
            0.,
            None,
        );
        assert!(party.is_sharing());
        party.announce(media(), 0., None);
        assert!(!party.is_sharing());
        assert_eq!(party.shares(&selection.film.id), None);
    }

    fn shared_media(info: SharedInfo) -> PartyMedia {
        PartyMedia {
            film_id: share::film_id(info),
            video_id: share::film_id(info),
            shared: Some(info),
            ..media()
        }
    }

    fn unshared(received: &mut tokio::sync::mpsc::UnboundedReceiver<Input>) -> Vec<SharedInfo> {
        std::iter::from_fn(|| received.try_recv().ok())
            .filter_map(|input| match input {
                Input::Unshare(info) => Some(info),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_file_that_opens_after_the_host_chose_something_else_is_let_go() {
        let (mut party, mut received) = hosting();
        let (info, _) = share::preview().unwrap();
        host_of(&mut party).share_asks = 1;
        host_of(&mut party).sharing = Sharing::Opening("/a.mkv".into());
        party.announce(media(), 0., None);
        assert!(!party.opening_file());
        assert_eq!(party.opened_file(1, Some(info), None), None);
        assert_eq!(unshared(&mut received), [info]);

        // An earlier file's answer is not taken for the one asked for since.
        host_of(&mut party).share_asks = 3;
        host_of(&mut party).sharing = Sharing::Opening("/c.mkv".into());
        assert_eq!(party.opened_file(2, Some(info), None), None);
        assert_eq!(unshared(&mut received), [info]);
        // The limit may have changed since it was picked.
        let opened = party.opened_file(3, Some(info), Some(500));
        assert_eq!(opened, Some("/c.mkv".into()));
        let told = received.try_recv();
        assert!(matches!(told, Ok(Input::ShareLimit(Some(500)))));
    }

    #[test]
    fn a_shared_film_that_starts_stays_shared_when_another_file_was_opening() {
        let (first, _) = share::preview().unwrap();
        let late = serde_json::json!({ "generation": 9, "size": 5_000_000 });
        let late: SharedInfo = serde_json::from_value(late).unwrap();
        let (mut party, mut received) = hosting();
        host_of(&mut party).sharing = Sharing::On(first);
        party.announce(shared_media(first), 0., None);
        party.view.gate = Some(Gate::Lobby);
        host_of(&mut party).share_asks = 2;
        host_of(&mut party).sharing = Sharing::Opening("/b.mkv".into());
        party.drop_opening();
        assert!(matches!(party.host().unwrap().sharing, Sharing::On(info) if info == first));
        assert_eq!(party.opened_file(2, Some(late), None), None);
        assert_eq!(unshared(&mut received), [late], "only the late one goes");
    }

    #[test]
    fn a_film_that_starts_leaves_a_file_still_opening_behind() {
        let (info, _) = share::preview().unwrap();
        for gate in [None, Some(Gate::Lobby)] {
            let (mut party, mut received) = hosting();
            party.announce(media(), 0., None);
            party.view.gate = gate;
            host_of(&mut party).share_asks = 1;
            host_of(&mut party).sharing = Sharing::Opening("/a.mkv".into());
            party.announce_playing(media(), 0., None);
            assert!(!party.opening_file());
            assert_eq!(party.opened_file(1, Some(info), None), None);
            assert_eq!(unshared(&mut received), [info]);
        }
        // Picked while the film plays, it is for after it.
        let (mut party, _received) = hosting();
        party.announce(media(), 0., None);
        party.view.gate = Some(Gate::Ready);
        host_of(&mut party).sharing = Sharing::Opening("/a.mkv".into());
        party.announce_playing(media(), 0., None);
        assert!(party.opening_file());
    }

    #[test]
    fn a_file_picked_while_a_film_loads_survives_another_source_and_that_player_closing() {
        let (mut party, mut received) = hosting();
        let (info, _) = share::preview().unwrap();
        party.announce(media(), 0., None);
        host_of(&mut party).sharing = Sharing::On(info);
        let mut other_source = media();
        other_source.release.label = "Another release".into();
        party.announce(other_source, 0., None);
        party.close_film();
        assert_eq!(party.shares(&share::film_id(info)), Some(info));
        assert_eq!(unshared(&mut received), []);
    }

    #[test]
    fn a_shared_file_stays_shared_while_another_is_opened_and_ends_with_its_player() {
        let (mut party, mut received) = hosting();
        let (info, _) = share::preview().unwrap();
        host_of(&mut party).sharing = Sharing::On(info);
        party.announce(shared_media(info), 0., None);
        host_of(&mut party).sharing = Sharing::Failed(ShareError::File(FileError::NotAVideo));
        assert_eq!(party.shares(&share::film_id(info)), Some(info));
        party.close_film();
        assert_eq!(party.shares(&share::film_id(info)), None);
        assert_eq!(unshared(&mut received), [info]);
    }

    #[test]
    fn only_a_dropped_connection_offers_rejoin() {
        let mut party = member_watching("tt1");
        guest_of(&mut party).invite = Some("panorama://party/x".into());
        party.view.link = Link::Ended(EndReason::Lost);
        assert_eq!(party.rejoin_invite(), Some("panorama://party/x"));
        party.view.link = Link::Ended(EndReason::Left);
        assert_eq!(party.rejoin_invite(), None);
        party.view.link = Link::Live;
        assert_eq!(party.rejoin_invite(), None);
    }

    #[test]
    fn a_dropped_friend_rejoins_on_their_own_for_ten_minutes_then_by_hand() {
        let mut party = member_watching("tt1");
        guest_of(&mut party).invite = Some("panorama://party/x".into());
        party.view.link = Link::Ended(EndReason::Failed(TransportError::Timeout));
        let now = Instant::now();
        assert_eq!(
            party.rejoin_after(now),
            None,
            "a first join that never got in"
        );
        party.view.me = Some(1);
        party.view.link = Link::Ended(EndReason::Lost);
        guest_of(&mut party).retry.dropped_at = Some(now);
        let mut since = Duration::ZERO;
        let mut delays = Vec::new();
        while let Some(delay) = party.rejoin_after(now + since) {
            delays.push(delay.as_secs());
            since += delay;
            guest_of(&mut party).retry.tries += 1;
        }
        assert_eq!(delays[..6], [2, 5, 10, 15, 30, 30]);
        assert!(delays[4..].iter().all(|delay| *delay == 30));
        assert!((570..=600).contains(&since.as_secs()), "{since:?}");
        assert_eq!(party.rejoin_invite(), Some("panorama://party/x"));
        party.view.link = Link::Ended(EndReason::Reconnecting);
        assert_eq!(party.rejoin_invite(), None);
        party.view.link = Link::Ended(EndReason::Left);
        guest_of(&mut party).retry = Retry::default();
        assert_eq!(party.rejoin_after(now), None);
    }

    #[test]
    fn leaving_or_joining_by_hand_calls_off_a_rejoin() {
        let mut party = member_watching("tt1");
        party.view.link = Link::Ended(EndReason::Reconnecting);
        assert!(waits_to_rejoin(Some(&party)));
        assert!(!waits_to_rejoin(None), "they left");
        party.view.link = Link::Connecting;
        assert!(!waits_to_rejoin(Some(&party)), "already joining");
        // The wait itself goes with the seat, and never comes along to the next try.
        guest_of(&mut party).rejoin = Some(Task::ready(()));
        assert!(party.keep().unwrap().rejoin.is_none());
    }

    #[test]
    fn the_pill_counts_people_only_once_there_are_friends() {
        let (mut party, _) = hosting();
        assert_eq!(party.pill_label(), "Watch party");
        assert!(!party.plays_for_everyone());
        party.view = crate::party_lobby::preview(true);
        assert_eq!(party.pill_label(), "Watch party · 5");
        assert!(party.plays_for_everyone());
    }

    #[test]
    fn only_another_film_pulls_a_friend_away() {
        let party = member_watching("tt1");
        assert!(!party.pulls_friend_away("tt1", "tt1"));
        assert!(party.pulls_friend_away("tt2", "tt2"));
        assert!(party.pulls_friend_away("tt1", "tt1:1:2"));
    }

    #[test]
    fn a_host_is_never_asked_to_leave_their_own_party() {
        let (party, _) = hosting();
        assert!(!party.pulls_friend_away("tt2", "tt2"));
    }

    #[test]
    fn only_reuse_the_open_release_once_after_a_reconnect() {
        let (mut party, _) = joined();
        says(&party, (MemberState::Playing, 42., None));
        guest_of(&mut party).resume = Some(media());
        assert!(party.take_resume(&media()));
        assert!(!party.take_resume(&media()));
        guest_of(&mut party).resume = Some(media());
        let mut changed = media();
        changed.release.label.push_str("other");
        assert!(!party.take_resume(&changed));
        guest_of(&mut party).resume = Some(media());
        says(&party, (MemberState::Away, 42., None));
        assert!(!party.take_resume(&media()));
    }

    /// A copy of the film from another addon, as its addon labels it.
    fn copy_of(label: &str) -> ReleaseMetadata {
        (&PartyRelease {
            cached: None,
            addon: "com.guest.addon".into(),
            torrent: None,
            label: label.into(),
            binge_group: None,
            file_name: None,
            file_size: None,
        })
            .into()
    }

    /// The last offset and match the party heard.
    fn told(received: &mut tokio::sync::mpsc::UnboundedReceiver<Input>) -> (Option<i32>, bool) {
        let (mut offset, mut detour) = (None, false);
        while let Ok(input) = received.try_recv() {
            match input {
                Input::Offset(value) => offset = Some(value.millis()),
                Input::Detour => detour = true,
                _ => {}
            }
        }
        (offset, detour)
    }

    fn guest() -> (Party, tokio::sync::mpsc::UnboundedReceiver<Input>) {
        let (mut party, received) = joined();
        guest_of(&mut party).film.media = Some(media());
        (party, received)
    }

    fn set_offset(party: &mut Party, millis: i32) {
        party.copy_mut().unwrap().offset = TimelineOffset::from_millis(millis);
    }

    #[test]
    fn only_an_agreed_copy_may_play() {
        let (mut party, mut received) = guest();
        let (mine, other) = (copy_of("Film 720p WEB-DL"), copy_of("Film 480p"));
        assert!(!party.may_play(&mine));
        // Opened without being agreed to, so it is not taken as the guest's copy.
        party.plays(Some(mine.clone()));
        assert_eq!(party.copy(), None);
        party.accept(mine.clone());
        assert!(told(&mut received).1, "nobody waits while it opens");
        assert!(party.may_play(&mine) && !party.may_play(&other));
        let mut cut = media();
        cut.release.label = "Film Theatrical Cut".into();
        guest_of(&mut party).film.media = Some(cut);
        let extended = copy_of("Film Extended Cut");
        party.accept(extended.clone());
        assert!(!party.may_play(&extended), "another cut never may");
    }

    #[test]
    fn an_agreed_copy_stays_agreed_when_its_label_changes() {
        let file = |label: &str, size| -> ReleaseMetadata {
            (&PartyRelease {
                cached: None,
                addon: "com.guest.addon".into(),
                torrent: None,
                label: label.into(),
                binge_group: None,
                file_name: Some("Film.2026.720p.WEB-DL.mkv".into()),
                file_size: Some(size),
            })
                .into()
        };
        let (mut party, mut received) = guest();
        party.accept(file("Film 4d", 9));
        party.plays(Some(file("Film 4d", 9)));
        set_offset(&mut party, 1_300);
        let relabelled = file("Film 5d", 9);
        assert!(party.may_play(&relabelled));
        party.plays(Some(relabelled));
        assert_eq!(told(&mut received).0, Some(1_300));
        assert!(!party.may_play(&file("Film 4d", 8)), "another file");
    }

    #[test]
    fn an_offset_belongs_to_one_pair_of_copies() {
        let (mut party, mut received) = guest();
        let (mine, other) = (copy_of("Film 720p WEB-DL"), copy_of("Film 480p"));
        party.accept(mine.clone());
        party.plays(Some(mine.clone()));
        set_offset(&mut party, 1_300);
        // The same copy opened again, as after a retry, stays set.
        party.accept(mine.clone());
        party.plays(Some(mine.clone()));
        assert_eq!(told(&mut received).0, Some(1_300));
        party.accept(other.clone());
        party.plays(Some(other));
        assert_eq!(told(&mut received).0, Some(0));

        party.accept(mine.clone());
        set_offset(&mut party, 1_300);
        // The host closed the film and opened the same release again.
        guest_of(&mut party).film.media = None;
        assert_eq!(party.copy(), None);
        guest_of(&mut party).film.media = Some(media());
        party.tell_copy();
        assert_eq!(told(&mut received).0, Some(1_300));
        let mut next = media();
        next.release.label = "Film 2160p".into();
        guest_of(&mut party).film.media = Some(next);
        assert!(!party.may_play(&mine), "another release asks again");
        party.plays(Some(mine));
        assert_eq!(told(&mut received).0, Some(0));
    }

    /// The service reports what matching found.
    fn finds(party: &mut Party, sound: SoundMatch) {
        let mut view = party.view.clone();
        view.sound = sound;
        party.show(view);
    }

    fn listens(received: &mut tokio::sync::mpsc::UnboundedReceiver<Input>) -> Vec<bool> {
        std::iter::from_fn(|| received.try_recv().ok())
            .filter_map(|input| match input {
                Input::Listen { on, .. } => Some(on),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_match_by_sound_sets_the_offset_only_when_asked_to() {
        let found = SoundMatch::Matched(TimelineOffset::from_millis(1_300));
        let (mut party, mut received) = guest();
        // This friend turned matching off, so it never comes on by itself.
        guest_of(&mut party).declined_matching = true;
        let mine = copy_of("Film 720p WEB-DL");
        party.accept(mine.clone());
        party.plays(Some(mine));
        told(&mut received);
        finds(&mut party, found);
        assert_eq!(told(&mut received).0, None, "nobody asked");

        finds(&mut party, SoundMatch::Off);
        party.set_matching(true);
        assert_eq!(listens(&mut received), [true]);
        finds(&mut party, SoundMatch::Listening);
        finds(&mut party, found);
        assert_eq!(told(&mut received).0, Some(1_300));
        // Checking again after a jump, and a hair's difference, move nothing.
        finds(
            &mut party,
            SoundMatch::Checking(TimelineOffset::from_millis(1_300)),
        );
        finds(
            &mut party,
            SoundMatch::Matched(TimelineOffset::from_millis(1_340)),
        );
        assert_eq!(told(&mut received).0, None);
        party.set_matching(false);
        assert_eq!(party.copy().unwrap().offset.millis(), 1_300);
    }

    #[test]
    fn another_release_turns_matching_on_unless_the_friend_said_no() {
        let mine = copy_of("Film 720p WEB-DL");
        let (mut party, mut received) = guest();
        party.accept(mine.clone());
        party.plays(Some(mine.clone()));
        assert_eq!(
            listens(&mut received),
            [true],
            "a different release is matched"
        );

        let (mut party, mut received) = guest();
        guest_of(&mut party).declined_matching = true;
        party.accept(mine.clone());
        party.plays(Some(mine.clone()));
        assert_eq!(listens(&mut received), Vec::<bool>::new());

        let (mut party, mut received) = guest();
        party.accept(mine.clone());
        party.copy_mut().unwrap().by_hand = true;
        party.plays(Some(mine));
        assert_eq!(
            listens(&mut received),
            Vec::<bool>::new(),
            "a hand-set offset stays"
        );
    }

    #[test]
    fn matching_turned_off_stays_off_after_a_reconnect() {
        let mine = copy_of("Film 720p WEB-DL");
        for declined in [false, true] {
            let (mut before, _received) = guest();
            guest_of(&mut before).declined_matching = declined;
            before.accept(mine.clone());
            let (mut party, mut received) = guest();
            party.take_up(before.keep().unwrap());
            party.plays(Some(mine.clone()));
            assert_eq!(party.matching(), !declined);
            assert_eq!(listens(&mut received).is_empty(), declined);
        }
    }

    #[test]
    fn the_hosts_own_file_is_not_compared_with_itself() {
        let mut party = offered();
        guest_of(&mut party).copy = None;
        party.plays(Some(copy_of("Film 720p WEB-DL")));
        assert!(!party.matching(), "whatever its release says");
        // The party moves to a release this friend has another copy of.
        guest_of(&mut party).film.media.as_mut().unwrap().shared = None;
        party.accept(copy_of("Film 720p WEB-DL"));
        party.plays(Some(copy_of("Film 720p WEB-DL")));
        assert!(party.matching());
    }

    #[test]
    fn a_likely_match_moves_nothing() {
        let (mut party, mut received) = guest();
        let mine = copy_of("Film 720p WEB-DL");
        party.accept(mine.clone());
        party.plays(Some(mine));
        told(&mut received);
        let offset = TimelineOffset::from_millis(1_300);
        finds(&mut party, SoundMatch::Likely(offset));
        assert_eq!(told(&mut received).0, None);
        assert!(party.needs_sound(), "it goes on listening to make sure");
        // Unless they'd rather not wait.
        party.use_likely();
        assert_eq!(told(&mut received).0, Some(1_300));
        finds(&mut party, SoundMatch::Matched(offset));
        assert_eq!(told(&mut received).0, None, "already there");
        party.copy_mut().unwrap().offset = TimelineOffset::default();
        // A shared theme ended and nothing after it agreed.
        finds(&mut party, SoundMatch::NoMatch);
        assert_eq!(party.copy().unwrap().offset.millis(), 0);
        finds(&mut party, SoundMatch::Matched(offset));
        assert_eq!(told(&mut received).0, Some(1_300));
    }

    #[test]
    fn a_likely_match_nothing_bears_out_gives_back_the_offset_before_it() {
        let offset = TimelineOffset::from_millis;
        let start = || {
            let (mut party, mut received) = guest();
            let mine = copy_of("Film 720p WEB-DL");
            party.accept(mine.clone());
            party.plays(Some(mine));
            set_offset(&mut party, 400);
            finds(&mut party, SoundMatch::Likely(offset(3_000)));
            party.use_likely();
            assert_eq!(told(&mut received).0, Some(3_000));
            (party, received)
        };
        let (mut party, mut received) = start();
        // Another theme, taken as well, is no place to go back to.
        finds(&mut party, SoundMatch::Likely(offset(9_000)));
        party.use_likely();
        finds(&mut party, SoundMatch::Listening);
        assert_eq!(told(&mut received).0, Some(9_000));
        finds(&mut party, SoundMatch::NoMatch);
        assert_eq!(told(&mut received).0, Some(400));
        assert_eq!(party.copy().unwrap().offset.millis(), 400);

        // Once it was right, a later scene without a match takes nothing back.
        let (mut party, mut received) = start();
        finds(&mut party, SoundMatch::Matched(offset(3_000)));
        finds(&mut party, SoundMatch::NoMatch);
        assert_eq!(told(&mut received).0, None);
        assert_eq!(party.copy().unwrap().offset.millis(), 3_000);
    }

    #[test]
    fn only_a_film_or_an_episode_both_copies_name_is_surely_the_same() {
        let surely = |kind, host: &str, mine: &str| {
            let (mut party, mut received) = guest();
            let media = guest_of(&mut party).film.media.as_mut().unwrap();
            media.kind = kind;
            media.release.label = host.into();
            guest_of(&mut party).copy = Some(GuestCopy::new(media.clone(), copy_of(mine)));
            party.tell_copy();
            std::iter::from_fn(|| received.try_recv().ok())
                .find_map(|input| match input {
                    Input::Release { same_title, .. } => Some(same_title),
                    _ => None,
                })
                .unwrap()
        };
        assert!(surely(Kind::Movie, "Film 1080p", "Film 720p"));
        assert!(surely(Kind::Series, "Show S01E02", "Show s01e02 720p"));
        assert!(!surely(Kind::Series, "Show S01E02", "Show 720p"));
        assert!(!surely(Kind::Anime, "Show - 02", "Show - 02 720p"));
        assert!(!surely(Kind::Series, "Show S01E02", "Show S01E03"));
    }

    #[test]
    fn copies_with_one_name_are_matched_once_their_lengths_differ() {
        let (mut party, mut received) = guest();
        let mine = ReleaseMetadata::from(&media().release);
        party.accept(mine.clone());
        party.plays(Some(mine));
        assert_eq!(listens(&mut received), Vec::<bool>::new());
        let mut view = party.view.clone();
        view.different_length = true;
        party.show(view);
        assert_eq!(listens(&mut received), [true]);
    }

    #[test]
    fn an_offset_set_by_hand_wins_until_automatic_is_asked_for_again() {
        let matched = |ms| SoundMatch::Matched(TimelineOffset::from_millis(ms));
        let (mut party, mut received) = guest();
        let mine = copy_of("Film 720p WEB-DL");
        party.accept(mine.clone());
        party.plays(Some(mine));
        party.set_matching(true);
        finds(&mut party, matched(1_300));
        party.copy_mut().unwrap().by_hand = true;
        set_offset(&mut party, 2_000);
        told(&mut received);
        finds(&mut party, SoundMatch::Checking(TimelineOffset::default()));
        finds(&mut party, matched(1_310));
        assert_eq!(told(&mut received).0, None);
        assert_eq!(party.copy().unwrap().offset.millis(), 2_000);
        // The match still holds, so going back needs no new minute of listening.
        party.set_matching(true);
        assert_eq!(told(&mut received).0, Some(1_310));

        // A copy cut differently keeps its offset and stops being listened to; asking again
        // starts over.
        finds(&mut party, SoundMatch::DifferentCut);
        assert!(!party.needs_sound());
        assert_eq!(told(&mut received).0, None);
        party.set_matching(true);
        assert_eq!(listens(&mut received), [true]);
    }

    #[test]
    fn a_match_is_never_carried_to_another_copy() {
        let (mut party, mut received) = guest();
        let (mine, other) = (copy_of("Film 720p WEB-DL"), copy_of("Film 480p"));
        party.accept(mine.clone());
        party.plays(Some(mine));
        party.set_matching(true);
        let found = SoundMatch::Matched(TimelineOffset::from_millis(1_300));
        let mut delayed = party.view.clone();
        delayed.sound = found;
        listens(&mut received);
        party.accept(other.clone());
        party.plays(Some(other));
        party.show(delayed);
        assert_eq!(party.view.sound, SoundMatch::Listening);
        assert_eq!(party.copy().unwrap().offset.millis(), 0);
        finds(&mut party, found);
        assert_eq!(party.copy().unwrap().offset.millis(), 1_300);
        assert_eq!(
            listens(&mut received),
            [true, true],
            "matched afresh when it is chosen, and again once it plays"
        );
    }

    #[test]
    fn a_copy_still_opening_is_not_given_the_match_of_the_one_before() {
        let (mut party, mut received) = guest();
        let (mine, other) = (copy_of("Film 720p WEB-DL"), copy_of("Film 480p"));
        party.accept(mine.clone());
        party.plays(Some(mine));
        party.set_matching(true);
        finds(&mut party, SoundMatch::Listening);
        assert!(party.needs_sound());
        party.accept(other.clone());
        assert!(!party.needs_sound(), "the old copy is still what plays");
        // The old copy's sound went on being compared under the new choice.
        let found = SoundMatch::Matched(TimelineOffset::from_millis(1_300));
        finds(&mut party, found);
        assert_eq!(party.copy().unwrap().offset.millis(), 0);
        let mut delayed = party.view.clone();
        delayed.sound = found;
        party.plays(Some(other));
        party.show(delayed);
        assert_eq!(party.copy().unwrap().offset.millis(), 0);
        assert_eq!(told(&mut received).0, Some(0));
        assert!(party.needs_sound());
    }

    #[test]
    fn a_wait_that_ends_by_itself_is_one_to_pause() {
        let (mut party, _received) = hosting();
        host_of(&mut party).media = Some(media());
        assert!(!party.resumes_by_itself());
        party.view.resumes = true;
        assert!(party.resumes_by_itself());
        let (mut party, _received) = guest();
        party.view.gate = Some(Gate::Waiting(2));
        assert!(party.resumes_by_itself());
        party.view.link = Link::Ended(EndReason::Reconnecting);
        assert!(!party.resumes_by_itself(), "controls are local again");
    }

    #[derive(Clone, Debug)]
    enum Op {
        /// The host moves to another release.
        Host(usize),
        Choose(usize),
        /// The copy chosen last opens.
        Open,
        ByHand(i32),
        Automatic(bool),
        /// The service matches what it has been hearing.
        Find,
        /// The oldest view still on its way arrives.
        Deliver,
    }

    fn any_op() -> impl proptest::strategy::Strategy<Value = Op> {
        use proptest::prelude::*;
        prop_oneof![
            1 => (0..2usize).prop_map(Op::Host),
            3 => (0..3usize).prop_map(Op::Choose),
            4 => Just(Op::Open),
            2 => (-5_000..5_000i32).prop_map(Op::ByHand),
            2 => any::<bool>().prop_map(Op::Automatic),
            4 => Just(Op::Find),
            5 => Just(Op::Deliver),
        ]
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig {
            failure_persistence: None,
            ..Default::default()
        })]

        /// However late a match arrives, it moves only the pair of copies it was heard in, and
        /// never one set by hand.
        #[test]
        fn late_matches_never_move_another_copy_or_a_manual_offset(
            ops in proptest::collection::vec(any_op(), 1..60),
        ) {
            let hosts = |index: usize| {
                let mut media = media();
                media.release.label = format!("Film {index} 1080p");
                media
            };
            let copies = ["Film 720p WEB-DL", "Film 480p", "Film 576p"].map(copy_of);
            let offset_of = |host: usize, copy: usize| (host * 10 + copy + 1) as i32 * 10_000;
            let (mut party, mut received) = guest();
            guest_of(&mut party).film.media = Some(hosts(0));
            let (mut host, mut chosen) = (0, 0);
            let mut plays: Option<(usize, usize)> = None;
            let mut by_hand: Option<i32> = None;
            let mut service = party.view.clone();
            let mut late = std::collections::VecDeque::new();
            for op in ops {
                match op {
                    Op::Host(next) if next != host => {
                        host = next;
                        guest_of(&mut party).film.media = Some(hosts(next));
                        (plays, by_hand) = (None, None);
                        service.sound = SoundMatch::Listening;
                    }
                    Op::Host(_) => {}
                    Op::Choose(copy) => {
                        if party.copy().is_none_or(|held| held.mine != copies[copy]) {
                            by_hand = None;
                        }
                        chosen = copy;
                        party.accept(copies[copy].clone());
                    }
                    Op::Open => {
                        party.plays(Some(copies[chosen].clone()));
                        plays = party.copy().map(|_| (host, chosen));
                    }
                    Op::ByHand(millis) => {
                        if let Some(copy) = party.copy_mut().filter(|copy| copy.host == hosts(host)) {
                            copy.offset = TimelineOffset::from_millis(millis);
                            copy.by_hand = true;
                            by_hand = Some(millis);
                        }
                    }
                    Op::Automatic(on) => {
                        party.set_matching(on);
                        if on {
                            by_hand = None;
                        }
                    }
                    Op::Find => {
                        if let Some((host, copy)) = plays.filter(|_| party.needs_sound()) {
                            service.sound = SoundMatch::Matched(TimelineOffset::from_millis(
                                offset_of(host, copy),
                            ));
                            late.push_back(service.clone());
                        }
                    }
                    Op::Deliver => {
                        if let Some(view) = late.pop_front() {
                            party.show(view);
                        }
                    }
                }
                while let Ok(input) = received.try_recv() {
                    if let Input::Listen { on, epoch } = input {
                        service.sound_epoch = epoch;
                        service.sound = if on { SoundMatch::Listening } else { SoundMatch::Off };
                        late.push_back(service.clone());
                    }
                }
                let Some(copy) = party.copy() else { continue };
                let offset = copy.offset.millis();
                let own = copies.iter().position(|known| *known == copy.mine).unwrap();
                match by_hand {
                    Some(millis) => proptest::prop_assert_eq!(offset, millis),
                    None => proptest::prop_assert!(
                        // An offset once set by hand may stand until a match replaces it.
                        offset.abs() < 10_000 || offset == offset_of(host, own),
                        "copy {own} was given {offset}"
                    ),
                }
            }
        }
    }

    #[test]
    fn the_player_listens_only_while_both_sides_use_it() {
        let (mut party, _received) = guest();
        assert!(!party.needs_sound());
        party.set_matching(true);
        finds(&mut party, SoundMatch::Listening);
        assert!(party.needs_sound());
        party.view.link = Link::Ended(EndReason::Reconnecting);
        assert!(!party.needs_sound());
        party.view.link = Link::Live;
        party.set_matching(false);
        assert!(!party.needs_sound());

        let (mut party, _received) = hosting();
        assert!(!party.needs_sound());
        party.view.wants_sound = true;
        assert!(party.needs_sound());
    }

    #[test]
    fn a_dropped_connection_keeps_judging_copies_by_the_hosts_film() {
        let (mut party, _) = guest();
        let mine = copy_of("Film 720p WEB-DL");
        party.accept(mine.clone());
        let seat = guest_of(&mut party);
        seat.resume = seat.film.media.take();
        assert!(party.may_play(&mine));
        assert!(!party.may_play(&copy_of("Film 480p")));
    }

    #[test]
    fn asking_not_to_be_waited_for_outlasts_a_dropped_connection() {
        let (mut party, _received) = guest();
        assert_eq!(party.no_wait_film(), None);
        party.view.no_wait = true;
        let film = party.media().map(|media| media.film_id.clone());
        let seat = guest_of(&mut party);
        seat.resume = seat.film.media.take();
        let asked = party.no_wait_film();
        assert_eq!(asked.as_ref().map(|(film, _)| film.clone()), film);
        // The next try may drop too, before the host says what plays.
        let (mut again, _received) = guest();
        guest_of(&mut again).no_wait = asked.clone();
        assert_eq!(again.no_wait_film(), asked);
    }

    #[test]
    fn reconnecting_keeps_controls_local_until_the_link_is_live() {
        let mut party = member_watching("film");
        guest_of(&mut party).retry.tries = 1;
        for link in [
            Link::Ended(EndReason::Reconnecting),
            Link::Starting,
            Link::Connecting,
        ] {
            party.view.link = link;
            assert!(party.reconnecting());
            assert!(!party.steers_playback());
        }
        party.view.link = Link::Live;
        assert!(!party.reconnecting());
        assert!(party.steers_playback());
    }

    #[test]
    fn a_host_fallback_announces_the_new_release_at_the_current_position() {
        let (mut party, mut events) = hosting();
        party.announce_playing(media(), 0., None);
        let mut fallback = media();
        fallback.release.label = "Film 720p".into();
        party.announce_playing(fallback.clone(), 42., None);
        let mut loads = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let Input::Media { media, at, .. } = event {
                loads.push((media, at));
            }
        }
        assert_eq!(loads, [(media(), 0.), (fallback, 42.)]);
    }

    #[test]
    fn playing_the_same_film_after_hiding_the_drawer_starts_the_party() {
        let (mut party, received) = hosting();
        party.announce(media(), 0., None);
        party.announce_playing(media(), 0., None);
        assert_eq!(gate_after(received), Gate::Ready);
    }

    #[test]
    fn a_film_the_hosts_player_opens_leaves_the_lobby() {
        let (mut party, received) = hosting();
        party.announce_playing(media(), 0.0, None);
        assert_eq!(gate_after(received), Gate::Ready);
    }

    #[test]
    fn a_film_announced_from_the_lobby_waits_for_start() {
        let (mut party, received) = hosting();
        party.announce(media(), 0.0, None);
        assert_eq!(gate_after(received), Gate::Lobby);
    }
}
