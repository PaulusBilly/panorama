//! A guest's own copy of the party's film: the one the party may play here, and how each copy
//! reads against the host's.
use panorama_core::{
    addons::{StreamGroup, StreamSource, StreamState},
    party::{
        Compatibility, Doubt, Evidence, Medium, PartyMedia, PartyRelease, ReleaseMetadata,
        TimelineOffset,
    },
};

use crate::playback::selection::SourceRef;

/// The addon keys of copies only a party plays. None is an installed addon's: those end in a
/// salted hash.
pub const HOST_COPY: &str = "party.host#copy";
pub const OWN_TORBOX: &str = "party.torbox#own";
/// What a host's link carries in place of the salt, after the addon it came from.
pub const PARTY_LINK: &str = "#party-link";
/// The same for a link the host lent, which runs out and only the host can renew.
pub const LENT_LINK: &str = "#party-lent";

/// Whether the addon key `addon` marks a copy that came with a party: the host's own link, one
/// they lent, their torrent, or their file found or shared for this party alone. Its link may
/// carry someone else's account, and is gone when the party is, so it must never be saved.
pub fn is_party_only(addon: &str) -> bool {
    matches!(addon, HOST_COPY | OWN_TORBOX | super::share::SHARED_FILE)
        || addon.ends_with(PARTY_LINK)
        || addon.ends_with(LENT_LINK)
}

/// A match this near the offset already set isn't worth the jump: playback drifts as far.
const SAME_OFFSET_MS: i32 = 80;

/// The copy a guest plays against one release of the host's, and how far apart they run.
/// Both belong to this pair: another copy or another release starts over.
#[derive(Clone, Debug, PartialEq)]
pub struct GuestCopy {
    pub host: PartyMedia,
    pub mine: ReleaseMetadata,
    pub offset: TimelineOffset,
    /// This person set the offset themselves, so matching by sound leaves it alone.
    pub by_hand: bool,
    /// The offset before this person took a likely one, until sound is sure of any.
    pub before_likely: Option<TimelineOffset>,
}

impl GuestCopy {
    pub fn new(host: PartyMedia, mine: ReleaseMetadata) -> Self {
        Self {
            host,
            mine,
            offset: TimelineOffset::default(),
            by_hand: false,
            before_likely: None,
        }
    }

    /// Whether moving it to `offset` would change nothing anyone hears.
    pub fn runs_at(&self, offset: TimelineOffset) -> bool {
        (self.offset.millis() - offset.millis()).abs() < SAME_OFFSET_MS
    }
}

/// `source` as its addon describes it.
pub fn describe(groups: &[StreamGroup], source: SourceRef) -> Option<ReleaseMetadata> {
    let (group, stream) = stream_at(groups, source)?;
    Some(ReleaseMetadata::of(group, stream))
}

/// The addon's name for the release `source` belongs to, which its other episodes share.
pub fn release_group(groups: &[StreamGroup], source: SourceRef) -> Option<String> {
    let (_, stream) = stream_at(groups, source)?;
    stream.stream.behavior_hints.binge_group.clone()
}

fn stream_at(groups: &[StreamGroup], at: SourceRef) -> Option<(&StreamGroup, &StreamSource)> {
    let group = groups.get(at.group)?;
    match &group.state {
        StreamState::Ready(streams) => Some((group, streams.get(at.stream)?)),
        _ => None,
    }
}

/// The copy described by `wanted`, unless two copies answer to it and no torrent tells them
/// apart.
pub fn find(wanted: &ReleaseMetadata, groups: &[StreamGroup]) -> Option<SourceRef> {
    let ranked = crate::playback::selection::ranked(groups);
    let mut found = ranked
        .iter()
        .filter(|at| describe(groups, **at).as_ref() == Some(wanted));
    if let Some(first) = found.next() {
        return (wanted.names_a_file() || found.next().is_none()).then_some(*first);
    }
    ranked
        .into_iter()
        .find(|at| describe(groups, *at).is_some_and(|copy| copy.is_copy(wanted)))
}

/// Whether playback may move to this copy without asking: only to the host's own file.
pub fn is_hosts_file(host: &PartyRelease, groups: &[StreamGroup], source: SourceRef) -> bool {
    describe(groups, source).is_some_and(|copy| copy.against(&host.into()) == Compatibility::Exact)
}

/// Why a copy does or does not line up, as its row says it.
pub fn reason(found: Compatibility) -> String {
    match found {
        Compatibility::DifferentEpisode => "Names a different episode".into(),
        Compatibility::Exact => "Same file as the host".into(),
        Compatibility::Likely(evidence) => match evidence {
            Evidence::Torrent => "Same torrent as the host".into(),
            Evidence::FileName => "Same file name as the host\u{2019}s".into(),
            Evidence::Label => "Same release name as the host\u{2019}s".into(),
            Evidence::Cut(cut) => format!("Both {}", cut.name()),
            Evidence::Medium(Medium::Web) => "Both WEB, no cut named".into(),
            Evidence::Medium(Medium::BluRay) => "Both Blu-ray, no cut named".into(),
        },
        Compatibility::Unknown(doubt) => match doubt {
            Doubt::Unnamed => "Doesn\u{2019}t say which cut it is".into(),
            Doubt::OnlyHostNames(cut) => {
                format!("The host has {}, this doesn\u{2019}t say", cut.name())
            }
            Doubt::OnlyYoursNames(cut) => {
                format!(
                    "This is {}, the host\u{2019}s doesn\u{2019}t say",
                    cut.name()
                )
            }
            Doubt::Ambiguous => "The names leave the cut open".into(),
            Doubt::OtherFile => "Another file in the host\u{2019}s torrent".into(),
        },
        Compatibility::Conflict { host, yours } => {
            format!("The host has {}, this is {}", host.name(), yours.name())
        }
    }
}
