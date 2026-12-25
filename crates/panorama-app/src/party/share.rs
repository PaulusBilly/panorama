//! A video file the host streams to the party from its own computer: the film both sides play
//! for it, and what a friend's machine holds while taking it.
use crate::{playback::selection::PlaybackSelection, services::Services};
use panorama_core::{
    media::fetch::MediaSource,
    party::{
        PartyMedia, is_hidden_char,
        media::{
            FileError, GuestMedia, MediaNetwork, MediaSetupError, MediaUp, PartyFetch, SharedInfo,
            Uploads, Viewer,
        },
    },
};
use std::{
    fmt,
    path::PathBuf,
    sync::{
        MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, mpsc::UnboundedReceiver};

/// What passing a shared file on to other friends means, wherever that is offered.
pub const PASS_ON: &str = "Sends parts of the video to the other friends, over your upload. They \
                           can see your internet address, and you theirs.";

const FILM: &str = "party-file-";
/// With no connection after this long, the two networks most likely don't allow one.
const NO_WAY: Duration = Duration::from_secs(20);
const MAX_NAME: usize = 200;

/// What to say in the lobby of a shared file while a connection runs through a relay: files
/// never do, so a friend who only gets through that way likely can't stream.
pub fn relay_warning(view: &super::PartyView) -> Option<String> {
    let names = (view.roster.iter())
        .filter(|row| view.relayed.contains(&row.member.member_id))
        .filter(|row| row.member.is_host != view.is_host())
        .map(|row| row.member.name.as_str())
        .collect::<Vec<_>>();
    if !view.is_host() {
        return (!names.is_empty()).then(|| {
            "You\u{2019}re connected to the host through a relay. Their video needs a direct \
             connection, so it may not reach you on this network."
                .into()
        });
    }
    let who = match names.as_slice() {
        [] => return None,
        [one] => format!("{one} is"),
        [one, two] => format!("{one} and {two} are"),
        many => format!("{} friends are", many.len()),
    };
    Some(format!(
        "{who} connected through a relay. Your video needs a direct connection, so it may not \
         reach them."
    ))
}

/// What this machine plays when asked for a shared file.
pub enum Local {
    /// The host opens its own file, so its film plays on after the party ends.
    File { info: SharedInfo, path: PathBuf },
    /// A friend streams it from the host and the friends passing it on.
    Party(PartyFetch),
}

impl Local {
    pub fn source(&self) -> MediaSource {
        match self {
            Self::File { info, .. } => info.source(),
            Self::Party(fetch) => fetch.source(),
        }
    }
}

impl Services {
    pub fn shared_file(&self) -> MutexGuard<'_, Option<Local>> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Why the host's file could not be shared.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShareError {
    File(FileError),
    Setup(MediaSetupError),
}

impl ShareError {
    pub fn text(self) -> &'static str {
        match self {
            Self::File(FileError::Open | FileError::Read | FileError::Changed) => {
                "Couldn’t open that file. Check that it’s still there and try again."
            }
            Self::File(FileError::NotAVideo) => "That can’t be streamed. Choose a video file.",
            Self::Setup(_) => "Couldn’t open a connection for friends to stream from. Try again.",
        }
    }
}

/// The id a shared file plays under. It names no catalog film.
pub fn film_id(info: SharedInfo) -> String {
    format!("{FILM}{}", info.generation)
}

/// The addon key a shared file plays under.
pub const SHARED_FILE: &str = "panorama.party#file";

/// Whether `film_id` is a file someone shares in a party rather than a film a catalog knows.
pub fn is_shared(film_id: &str) -> bool {
    film_id.starts_with(FILM)
}

/// The film a shared file plays as. Host and friends both build it from what the party says, so
/// they count as playing the same release. It names no installed addon, so the play never
/// reaches anyone's library.
pub fn selection(info: SharedInfo, title: &str, file_name: &str) -> Option<PlaybackSelection> {
    PlaybackSelection::on_its_own(
        film_id(info),
        title,
        SHARED_FILE,
        "Shared file",
        serde_json::json!({
            "url": info.source().as_str(),
            "behaviorHints": { "filename": file_name, "videoSize": info.size },
        }),
    )
}

/// The selection for a file the party's host announced, `None` when it shares none.
pub fn announced(media: &PartyMedia) -> Option<PlaybackSelection> {
    let name = media.release.file_name.as_deref().unwrap_or(&media.title);
    selection(media.shared?, &media.title, name)
}

/// The name friends see for the file at `path`, and the title it plays under.
pub fn names(path: &std::path::Path) -> (String, String) {
    let clean = |name: Option<&std::ffi::OsStr>| {
        let name = name.map(|name| name.to_string_lossy()).unwrap_or_default();
        let shown: String = name.chars().filter(|c| !is_hidden_char(*c)).collect();
        let shown: String = shown.trim().chars().take(MAX_NAME).collect();
        if shown.trim().is_empty() {
            "Video file".to_owned()
        } else {
            shown.trim_end().to_owned()
        }
    };
    (clean(path.file_name()), clean(path.file_stem()))
}

/// A made-up shared file for captures, and a host's view of friends streaming it.
pub(crate) fn preview() -> Option<(SharedInfo, PlaybackSelection)> {
    let info: SharedInfo =
        serde_json::from_value(serde_json::json!({ "generation": 1, "size": 4_200_000_000u64 }))
            .ok()?;
    let name = if crate::fixtures::worst() {
        "Family.Holiday.2019.Extended.Directors.Cut.2160p.UHD.HDR.TrueHD.Atmos.7.1.x265"
    } else {
        "Family holiday 2019"
    };
    Some((info, selection(info, name, &format!("{name}.mkv"))?))
}

pub(crate) fn preview_viewers(view: &mut super::PartyView) {
    let friends = view.roster.iter_mut().filter(|row| !row.member.is_host);
    for (at, row) in friends.enumerate() {
        row.stream = Some(Viewer {
            member_id: row.member.member_id,
            allowed: at != 2,
            streams: at < 2,
            helps: at == 0,
        });
    }
}

/// A friend's side of a file they agreed to stream. It outlives a dropped party connection, so
/// what was loaded stays and the file picks up where it was.
pub struct Receiving {
    pub info: SharedInfo,
    pub media: GuestMedia,
    way: Way,
    /// What to tell the host, for whichever party connection is up.
    ups: Mutex<UnboundedReceiver<MediaUp>>,
}

impl fmt::Debug for Receiving {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Receiving(..)")
    }
}

/// Whether there ever was a way to the host's computer.
struct Way {
    /// When this person last asked for one.
    started: std::sync::Mutex<Instant>,
    found: AtomicBool,
}

impl Way {
    fn new(started: Instant) -> Self {
        Self {
            started: started.into(),
            found: AtomicBool::new(false),
        }
    }

    fn look_again(&self, now: Instant) {
        self.found.store(false, Ordering::Relaxed);
        *self.started.lock().unwrap_or_else(PoisonError::into_inner) = now;
    }

    fn none(&self, reachable: bool, now: Instant) -> bool {
        let found = self.found.fetch_or(reachable, Ordering::Relaxed) || reachable;
        let started = *self.started.lock().unwrap_or_else(PoisonError::into_inner);
        !found && now.duration_since(started) >= NO_WAY
    }
}

impl Receiving {
    pub async fn start(
        info: SharedInfo,
        me: u32,
        uploads: Uploads,
    ) -> Result<Self, MediaSetupError> {
        let (up, ups) = tokio::sync::mpsc::unbounded_channel();
        let media = GuestMedia::start(info, me, uploads, MediaNetwork::Direct, up).await?;
        media.preload();
        Ok(Self {
            way: Way::new(Instant::now()),
            info,
            media,
            ups: Mutex::new(ups),
        })
    }

    /// Whether the host's computer has been out of reach since the last try began. Trying goes on,
    /// and once it was reached a drop is only a wait.
    pub fn no_way(&self) -> bool {
        self.way.none(self.media.reachable(), Instant::now())
    }

    /// Tries again as `me`: back in the party, or because this person asked. Asks the host again
    /// too, who may have stopped them.
    pub fn retry(&self, me: u32) {
        self.way.look_again(Instant::now());
        self.media.rejoined(me);
    }

    /// The next thing to tell the host.
    pub async fn up(&self) -> MediaUp {
        match self.ups.lock().await.recv().await {
            Some(up) => up,
            None => std::future::pending().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use panorama_core::party::{Compatibility, PartyRelease, ReleaseMetadata};
    use std::path::Path;

    fn info() -> SharedInfo {
        serde_json::from_value(serde_json::json!({ "generation": 7, "size": 5_000_000 })).unwrap()
    }

    #[test]
    fn a_friend_hears_when_there_was_never_a_way_to_the_host_but_not_after_a_drop() {
        let start = Instant::now();
        let never = Way::new(start);
        assert!(!never.none(false, start + NO_WAY / 2));
        assert!(never.none(false, start + NO_WAY));
        never.look_again(start + NO_WAY);
        assert!(!never.none(false, start + NO_WAY * 3 / 2), "trying again");
        assert!(never.none(false, start + NO_WAY * 2));
        assert!(!never.none(true, start + NO_WAY * 2), "found late");

        let dropped = Way::new(start);
        assert!(!dropped.none(true, start));
        assert!(!dropped.none(false, start + NO_WAY * 2));
        // Back in the party from another network, the way there was says nothing.
        dropped.look_again(start + NO_WAY * 2);
        assert!(!dropped.none(false, start + NO_WAY * 5 / 2));
        assert!(dropped.none(false, start + NO_WAY * 3));
    }

    fn media(selection: &PlaybackSelection) -> PartyMedia {
        PartyMedia {
            film_id: selection.film.id.clone(),
            kind: selection.film.kind,
            video_id: selection.video_id.clone(),
            title: selection.film.name.clone(),
            release: PartyRelease::of(&selection.groups[0], selection.selected().unwrap()),
            shared: Some(info()),
        }
    }

    #[test]
    fn a_friend_plays_the_same_film_and_release_as_the_host() {
        let (file_name, title) = names(Path::new("/films/My.Holiday.2019.mkv"));
        let host = selection(info(), &title, &file_name).unwrap();
        let friend = announced(&media(&host)).unwrap();
        assert_eq!(friend.film.id, host.film.id);
        assert!(is_shared(&friend.video_id));
        let of = |selection: &PlaybackSelection| {
            ReleaseMetadata::of(&selection.groups[0], selection.selected().unwrap())
        };
        assert_eq!(of(&friend).against(&of(&host)), Compatibility::Exact);
        assert!(matches!(
            crate::playback::source::resolve(friend.selected().unwrap()),
            Ok(crate::playback::source::ResolvedSource::Shared(source)) if source == info().source()
        ));
    }

    #[test]
    fn the_lobby_warns_only_of_connections_that_matter_here() {
        let mut host = crate::party_lobby::preview(true);
        let friends = (host.roster.iter())
            .filter(|row| !row.member.is_host)
            .map(|row| (row.member.member_id, row.member.name.clone()))
            .collect::<Vec<_>>();
        assert_eq!(relay_warning(&host), None);
        host.relayed = vec![friends[0].0];
        let one = relay_warning(&host).unwrap();
        assert!(one.starts_with(&format!("{} is connected", friends[0].1)));
        host.relayed = friends.iter().map(|(id, _)| *id).collect();
        assert!(relay_warning(&host).unwrap().contains("friends are"));

        let mut friend = crate::party_lobby::preview(false);
        friend.relayed = vec![friends[1].0];
        assert_eq!(relay_warning(&friend), None, "not this person's");
        let id = |row: &&crate::party::RosterRow| row.member.is_host;
        friend.relayed = vec![friend.roster.iter().find(id).unwrap().member.member_id];
        assert!(relay_warning(&friend).unwrap().contains("the host"));
    }

    #[test]
    fn a_file_without_a_usable_name_still_has_one() {
        assert_eq!(
            names(Path::new("/films/Trip\u{202E}4pm.mkv")),
            ("Trip4pm.mkv".into(), "Trip4pm".into())
        );
        assert_eq!(names(Path::new("/films/\u{200B}")).1, "Video file");
        let long = format!("/films/{}.mkv", "a".repeat(400));
        assert_eq!(names(Path::new(&long)).0.chars().count(), MAX_NAME);
    }

    #[test]
    fn only_a_shared_file_reads_as_one() {
        assert!(!is_shared("tt0111161"));
        assert!(!is_shared("magnet:0123"));
    }
}
