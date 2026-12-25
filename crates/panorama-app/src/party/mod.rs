//! A watch party run from the app: the network side lives on the services runtime
//! ([`service`]), and the GPUI side sees one [`PartyView`] and applies the party's commands to
//! the player.
pub mod copies;
pub mod follow;
pub mod handoff;
pub(crate) mod lent;
pub mod person;
mod seat;
mod service;
pub mod share;
mod state;

use crate::playback::{
    host::Command,
    model::{PlaybackModel, Status},
};
use panorama_core::{
    party::{
        Action, ByeReason, Gate, HostSettings, Knock, MemberState, MemberView, Notice, NoticeKind,
        PartyMedia, SoundMatch, SourceHealth,
        code::RoomCode,
        invites::ServiceError,
        is_hidden_char,
        media::Viewer,
        transport::{PathKind, TransportError},
    },
    store::{Key, Store},
};
use std::{collections::BTreeMap, fmt, time::Instant};

const SYNC: &str = "party.sync";

pub use copies::GuestCopy;
pub use state::{Blocked, Party, PendingPlay};

/// Notices kept for the panel and the toast, newest last.
pub const NOTICES: usize = 8;
/// Bytes of a display name, as the protocol allows.
const MAX_NAME: usize = 32;

/// A capture's made-up party, with `PANORAMA_WORST=1` swapping in the worst roster.
pub(crate) fn worst_case(mut view: PartyView) -> PartyView {
    if !crate::fixtures::worst() {
        return view;
    }
    let Some(template) = view.roster.first().cloned() else {
        return view;
    };
    view.roster = (crate::fixtures::worst_party().into_iter().enumerate())
        .map(|(index, (name, state))| {
            let mut row = template.clone();
            row.member.member_id = index as u32;
            row.member.name = name.into();
            row.member.state = state;
            row.member.is_host = index == 0;
            row
        })
        .collect();
    for entry in &mut view.notices {
        entry.notice.by = view.roster[5].member.name.clone();
    }
    view
}

/// Everything the interface shows about the party.
#[derive(Clone, Debug, PartialEq)]
pub struct PartyView {
    pub role: Role,
    pub link: Link,
    /// The host first, then members in join order.
    pub roster: Vec<RosterRow>,
    /// Whether members' play, pause and seek apply; otherwise only the host's do.
    pub anyone_controls: bool,
    pub notices: Vec<NoticeEntry>,
    /// Which of the host's track choices this person follows.
    pub sync: PartySync,
    /// Member: this person's roster id, once the host welcomed them.
    pub me: Option<u32>,
    /// What holds the party's timeline, once the host has said.
    pub gate: Option<Gate>,
    /// Member: the host measured this copy as a different length from its own.
    pub different_length: bool,
    /// Member: what matching this copy by sound has found.
    pub sound: SoundMatch,
    pub sound_epoch: u64,
    /// Host: a member matches by sound, so this player should listen to itself.
    pub wants_sound: bool,
    /// The player is paused only until those the party waits for are ready, or its start comes.
    pub resumes: bool,
    /// Host: only friends hold the party, so it could play on without them.
    pub can_play_on: bool,
    /// The people whose connection to the host has stayed on a relay for a while. On a friend's
    /// own screen, the host.
    pub relayed: Vec<u32>,
    /// Host: the friend the party waits for, when waiting won't help them for long because their
    /// source is slower than the film.
    pub waits_for_slow: Option<u32>,
    /// Member: this person's source keeps running dry because it is slower than the film.
    pub behind: bool,
    /// Member: the party goes on without this person for the rest of the film.
    pub no_wait: bool,
    /// Host: the room code friends can type instead of the full invite.
    pub code: Option<ShortCode>,
    /// Host: who used the room code and waits to be let in, first knock first.
    pub knocks: Vec<Knock>,
}

/// The host's room code, from the invite service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortCode {
    Creating,
    Ready(RoomCode),
    /// The service didn't answer: the full invite still works.
    Unavailable,
}

/// Whether this person's subtitles and audio follow the host's. Kept per install.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PartySync {
    pub subtitles: bool,
    pub audio: bool,
}

impl Default for PartySync {
    fn default() -> Self {
        Self {
            subtitles: true,
            audio: true,
        }
    }
}

impl PartySync {
    pub(crate) fn to_bytes(self) -> [u8; 2] {
        [u8::from(self.subtitles), u8::from(self.audio)]
    }

    pub(crate) fn load(store: Option<&Store>) -> Self {
        (|| {
            let bytes = store?.get(&Key::pref(SYNC).ok()?).ok()??;
            Some(Self::from_bytes(&bytes))
        })()
        .unwrap_or_default()
    }

    pub(crate) fn save(self, store: Option<&Store>) {
        if let (Some(store), Ok(key)) = (store, Key::pref(SYNC)) {
            let _ = store.set(&key, &self.to_bytes());
        }
    }

    /// Anything unreadable gives the default of following the host.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Self {
        match *bytes {
            [subtitles @ (0 | 1), audio @ (0 | 1)] => Self {
                subtitles: subtitles == 1,
                audio: audio == 1,
            },
            _ => Self::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Role {
    Host {
        /// Ready once a relay answers.
        invite: Option<InviteLink>,
        settings: HostSettings,
    },
    Member,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Link {
    /// Opening the network endpoint, and for a host, reaching a relay for the invite.
    Starting,
    /// Dialing the host and waiting for its welcome.
    Connecting,
    /// Member: reached the host by room code, waiting for the host to let them in.
    Knocking,
    Live,
    Ended(EndReason),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EndReason {
    /// This person left, or ended the party they hosted.
    Left,
    /// The host said goodbye: it ended the party, was full, or refused the link.
    Bye(ByeReason),
    /// The connection to the host dropped.
    Lost,
    /// The connection dropped and this window is about to join again on its own.
    Reconnecting,
    Failed(TransportError),
    /// The room code didn't lead to a party.
    Code(ServiceError),
}

#[derive(Clone, Debug, PartialEq)]
pub struct RosterRow {
    pub member: MemberView,
    /// How this person's connection runs: a member's to the host, or on a member's own
    /// screen, the host row shows its own connection to the host.
    pub path: Option<PathKind>,
    /// Host: whether this person streams the host's own file, while it plays one.
    pub stream: Option<Viewer>,
}

/// Host: how each person's source keeps up, by member id, when they lately said. Its own entity,
/// because it changes every few seconds and only the player's People list shows it.
#[derive(Debug, Default, PartialEq)]
pub struct PartyHealth(pub BTreeMap<u32, HeardHealth>);

/// How someone's source kept up at the moment they said so.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeardHealth {
    pub health: SourceHealth,
    pub at: Instant,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NoticeEntry {
    pub notice: Notice,
    pub at: Instant,
}

/// Made-up room code and knock for preview captures.
pub(crate) fn preview_door(view: &mut PartyView) {
    if view.is_host() {
        view.code = RoomCode::parse("K7MP4XQR").map(ShortCode::Ready);
        let name = if crate::fixtures::worst() {
            "Maximiliana Wolfeschlegelstein"
        } else {
            "Jordan"
        };
        view.knocks = vec![Knock {
            conn: panorama_core::party::ConnId(9),
            name: name.into(),
        }];
    }
}

/// The invite link. Its secret lets anyone join, so it never prints.
#[derive(Clone, PartialEq, Eq)]
pub struct InviteLink(String);

impl InviteLink {
    /// A made-up link for `--party-preview` captures.
    pub fn preview() -> Self {
        Self(format!(
            "{}#preview",
            panorama_core::party::transport::WEB_INVITE
        ))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for InviteLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InviteLink(..)")
    }
}

impl PartyView {
    fn new(role: Role, link: Link) -> Self {
        Self {
            role,
            link,
            roster: Vec::new(),
            anyone_controls: false,
            notices: Vec::new(),
            sync: PartySync::default(),
            me: None,
            gate: None,
            different_length: false,
            sound: SoundMatch::default(),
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
        }
    }

    pub fn is_host(&self) -> bool {
        matches!(self.role, Role::Host { .. })
    }

    /// Host: what Copy invite link copies. The short link once the room code is ready, the
    /// full invite when the invite service didn't answer, and nothing while either is coming.
    pub fn share_link(&self) -> Option<String> {
        let Role::Host {
            invite: Some(invite),
            ..
        } = &self.role
        else {
            return None;
        };
        match self.code {
            Some(ShortCode::Creating) => None,
            Some(ShortCode::Ready(code)) => Some(code.short_link()),
            Some(ShortCode::Unavailable) | None => Some(invite.as_str().to_owned()),
        }
    }

    /// Host: the room code, once the invite service issued it.
    pub fn room_code(&self) -> Option<RoomCode> {
        match self.code {
            Some(ShortCode::Ready(code)) if self.is_host() => Some(code),
            _ => None,
        }
    }

    pub fn ended(&self) -> Option<EndReason> {
        match self.link {
            Link::Ended(reason) => Some(reason),
            _ => None,
        }
    }

    fn notify(&mut self, notice: Notice) {
        self.notices.push(NoticeEntry {
            notice,
            at: Instant::now(),
        });
        let extra = self.notices.len().saturating_sub(NOTICES);
        self.notices.drain(..extra);
    }

    /// Whether `notice` says this person's own copy runs a different length from the host's.
    pub(crate) fn measured_apart(&self, notice: &Notice) -> bool {
        notice.kind == NoticeKind::DifferentLength
            && self.roster.iter().any(|row| {
                !row.member.is_host
                    && Some(row.member.member_id) == self.me
                    && row.member.name == notice.by
            })
    }

    /// The host's name, as members see it.
    fn host_name(&self) -> String {
        self.roster
            .iter()
            .find(|row| row.member.is_host)
            .map_or_else(|| "Host".to_owned(), |row| row.member.name.clone())
    }
}

/// Seconds of media a paused player needs ahead of it before it counts as ready to play.
const READY_CACHE: f64 = 3.0;

/// What the local player tells the party: its state, position and length. `None` while there
/// is nothing loaded to report.
pub fn member_state(model: &PlaybackModel) -> Option<(MemberState, f64, Option<f64>)> {
    let state = match model.status {
        Status::Idle => return None,
        Status::Preparing(_) => MemberState::Loading,
        Status::Buffering => MemberState::Buffering,
        Status::Ready if model.paused && thin_cache(model) => MemberState::Buffering,
        Status::Ready if model.paused => MemberState::Paused,
        // mpv calls a file ready before its first frames play; until the position moves the
        // party treats it as buffering, so the timeline waits for it.
        // So does a seek, still fetching its new spot while mpv calls it ready.
        Status::Ready if !model.advancing() || model.seeking() => MemberState::Buffering,
        Status::Ready => MemberState::Playing,
        Status::Ended => MemberState::Paused,
        Status::NoPeers | Status::Error(_) => MemberState::Failed,
    };
    let position = model.time.filter(|time| time.is_finite()).unwrap_or(0.0);
    Some((state, position.clamp(0.0, 86_400.0), model.duration))
}

/// Paused with too little media ahead to start playing, except near the end, where little
/// remains to cache.
fn thin_cache(model: &PlaybackModel) -> bool {
    let near_end = model
        .time
        .zip(model.duration)
        .is_some_and(|(time, duration)| duration - time <= READY_CACHE);
    model.cache_seconds.is_some_and(|ahead| ahead < READY_CACHE) && !near_end
}

/// Member: `next` is the host switching to another source of what plays now, not a new film
/// or episode.
pub fn switched_source(playing: Option<&PartyMedia>, next: &PartyMedia) -> bool {
    playing.is_some_and(|playing| {
        playing.film_id == next.film_id
            && playing.video_id == next.video_id
            && playing.release != next.release
    })
}

/// A user's play, pause or seek as the absolute action the party decides on. Anything else is
/// not the party's.
/// `resumes` is a party that plays again by itself: its paused player is not the user's pause,
/// so toggling asks for one.
pub fn user_action(command: &Command, model: &PlaybackModel, resumes: bool) -> Option<Action> {
    let within = |to: f64| {
        let end = model.duration.filter(|d| d.is_finite() && *d > 0.0);
        to.is_finite()
            .then(|| to.clamp(0.0, end.unwrap_or(86_400.0).min(86_400.0)))
    };
    match *command {
        Command::TogglePause if model.paused && !resumes => Some(Action::Play),
        Command::TogglePause => Some(Action::Pause),
        Command::SetPaused(true) => Some(Action::Pause),
        Command::SetPaused(false) => Some(Action::Play),
        Command::Seek(to) => within(to).map(|to| Action::Seek { to }),
        Command::SeekRelative(delta) => {
            within(model.time.unwrap_or(0.0) + delta).map(|to| Action::Seek { to })
        }
        _ => None,
    }
}

/// Members never roll into the next episode on their own: the host's next `load` moves them.
pub fn up_next_allowed(party: Option<&PartyView>) -> bool {
    party.is_none_or(|view| view.is_host() || view.ended().is_some())
}

/// A display name the protocol accepts: trimmed, no control or format characters, at most 32
/// characters.
pub fn display_name(raw: &str) -> Option<String> {
    let name = raw
        .chars()
        .filter(|c| !is_hidden_char(*c))
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_NAME)
        .collect::<String>()
        .trim_end()
        .to_owned();
    (!name.is_empty()).then_some(name)
}

/// The OS user's name, for a first party.
pub fn default_name() -> String {
    ["USER", "USERNAME"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find_map(|name| display_name(&name))
        .unwrap_or_else(|| "Guest".to_owned())
}

/// Party diagnostics, only with `PANORAMA_PARTY_TRACE=1`. Never pass a link, ticket, secret or
/// stream label.
pub(crate) fn trace(message: impl FnOnce() -> String) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("PANORAMA_PARTY_TRACE").is_some_and(|v| v == "1")) {
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis());
        crate::debug::log(format!("party wall_ms={wall} {}", message()));
    }
}

#[cfg(test)]
mod tests;

/// The host turned this person away for running another version. `update_out` is whether a newer
/// Panorama is out for them, which makes them the one behind; `None` before Panorama has checked.
pub(crate) fn version_mismatch_text(update_out: Option<bool>) -> &'static str {
    match update_out {
        Some(true) => "A newer Panorama is out. Update, then rejoin.",
        Some(false) => "The host is on an older Panorama. Ask them to update, then rejoin.",
        None => "You and the host are on different versions of Panorama. Update both, then rejoin.",
    }
}

/// Why the party ended for this person, as the player says it.
pub(crate) fn ended_text(reason: EndReason, host: bool) -> &'static str {
    match reason {
        EndReason::Left if host => "You ended the party. Everyone keeps watching on their own.",
        EndReason::Left => "You left the party.",
        EndReason::Bye(panorama_core::party::ByeReason::HostLeft) => {
            "The host ended the party. You can keep watching."
        }
        EndReason::Bye(panorama_core::party::ByeReason::Full) => {
            "That party is full. It holds 8 people."
        }
        EndReason::Bye(panorama_core::party::ByeReason::BadSecret) => {
            "That invite link doesn't work any more."
        }
        EndReason::Bye(panorama_core::party::ByeReason::VersionMismatch) => {
            "You and the host are on different versions of Panorama. Update both, then rejoin."
        }
        EndReason::Bye(panorama_core::party::ByeReason::Kicked) => {
            "The host removed you from the party."
        }
        EndReason::Bye(ByeReason::Denied) => "The host didn't let you in.",
        EndReason::Bye(ByeReason::BadCode) => {
            "That room code doesn't work any more. Ask the host for a new one."
        }
        EndReason::Bye(ByeReason::Unanswered) => {
            "The host didn't answer. Try again, or ask them to let you in."
        }
        EndReason::Code(ServiceError::NotFound) => {
            "No party has that code. Check it with whoever invited you."
        }
        EndReason::Code(ServiceError::Gone) => {
            "That room code has expired. Ask the host for a new one."
        }
        EndReason::Code(ServiceError::RateLimited) => {
            "Too many tries. Wait a few minutes, then try the code again."
        }
        EndReason::Code(ServiceError::Unavailable | ServiceError::Offline) => {
            "Couldn't look up the room code. Ask the host for the full invite link instead."
        }
        EndReason::Lost => "Lost the connection to the host. You can keep watching.",
        EndReason::Reconnecting => "Lost the connection to the host. Reconnecting…",
        EndReason::Failed(_) if host => {
            "Couldn’t start the party. Check your connection and try again."
        }
        EndReason::Failed(_) => {
            "Couldn't reach the host. Check your connection, or ask for a new invite link."
        }
    }
}

/// The same, in a lobby or over a film that ends with the party, with nothing to keep watching.
pub(crate) fn lobby_ended_text(reason: EndReason, host: bool) -> &'static str {
    match reason {
        EndReason::Left if host => "You ended the party.",
        EndReason::Bye(panorama_core::party::ByeReason::HostLeft) => "The host ended the party.",
        EndReason::Lost => "Lost the connection to the host.",
        EndReason::Reconnecting => "Lost the connection. Reconnecting…",
        reason => ended_text(reason, host),
    }
}
