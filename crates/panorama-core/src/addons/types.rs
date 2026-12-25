use crate::credits::fold_name;
use chrono::{Datelike, Utc};
use std::{borrow::Cow, fmt, pin::Pin, sync::Arc};

use futures::Stream;
use serde::{Deserialize, Serialize};
use stremio_core::types::resource::{Link, Stream as CoreStream};
use url::Url;

/// Local installation identity: manifest ID plus a salted transport hash.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct AddonKey(pub(super) String);

impl AddonKey {
    /// Returns the safe identifier used in preferences and cache keys.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a title is, as an addon types it. A catalog's kind and its items' kinds are
/// independent: Kitsu lists `anime` catalogs whose items are typed `series`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Movie,
    Series,
    Anime,
    /// What meta addons call a list of the viewer's own: a debrid library, a watchlist.
    Library,
    /// Anything an addon files under neither films nor shows.
    Other,
}

impl Kind {
    /// The type string addon requests carry.
    pub fn stremio(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Series => "series",
            Self::Anime => "anime",
            Self::Library => "library",
            Self::Other => "other",
        }
    }

    /// `None` for types Panorama has no screen for: live `tv` and `channel`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "movie" => Some(Self::Movie),
            "series" => Some(Self::Series),
            "anime" => Some(Self::Anime),
            "library" => Some(Self::Library),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

/// A catalog belonging to one local addon installation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogRef {
    /// Local installation identity.
    pub addon: AddonKey,
    /// Opaque catalog ID.
    pub catalog_id: String,
    /// Display name.
    pub name: String,
    /// The catalog's own type; stored selections from before series support are movies.
    #[serde(default)]
    pub kind: Kind,
}

/// One episode of a series or anime.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Episode {
    /// The addon's `Video.id`, opaque: `tt0386676:5:1`, `kitsu:12:5`. Never composed.
    pub id: String,
    /// Season number; 0 is specials, which sort last.
    pub season: u32,
    /// Episode number within the season.
    pub number: u32,
    /// Whether the addon numbered it. The watched bitfield lists unnumbered videos first.
    #[serde(default)]
    pub numbered: bool,
    /// Display title.
    pub title: String,
    /// Synopsis.
    pub overview: Option<String>,
    /// HTTPS still.
    pub thumbnail: Option<Url>,
    /// `YYYY-MM-DD` air date; a later date is shown but not playable.
    pub released: Option<String>,
    /// Length in minutes, from TMDB; addons rarely give one.
    #[serde(default)]
    pub runtime: Option<u32>,
    /// Streams the metadata itself carries, credited to the addon that sent it. Never stored:
    /// like any stream's, their links can hold account tokens and expire.
    #[serde(skip)]
    pub streams: Option<Arc<StreamGroup>>,
}

/// Which of a show's episodes are out on a given day.
pub struct Airing<'a> {
    today: &'a str,
    /// Season and number of the first regular episode dated later than today.
    upcoming: Option<(u32, u32)>,
}

impl<'a> Airing<'a> {
    /// Reads the dates in `episodes` as of `today` (`YYYY-MM-DD`).
    pub fn on(episodes: &[Episode], today: &'a str) -> Self {
        let upcoming = episodes
            .iter()
            .filter(|episode| episode.season != 0 && episode.numbered)
            .filter(|episode| episode.released.as_deref().is_some_and(|date| date > today))
            .map(|episode| (episode.season, episode.number))
            .min();
        Self { today, upcoming }
    }

    /// Whether `episode` is out. An undated one is, unless it comes after an episode that isn't:
    /// addons list the end of a running season before its dates are set.
    pub fn aired(&self, episode: &Episode) -> bool {
        match episode.released.as_deref() {
            Some(date) => date <= self.today,
            None if episode.season == 0 || !episode.numbered => true,
            None => self
                .upcoming
                .is_none_or(|upcoming| (episode.season, episode.number) < upcoming),
        }
    }
}

/// How many episodes into the show `video_id` is, counting every regular one before it. `None`
/// for a special, an unnumbered video, or a list with a gap before it.
pub fn absolute_number(episodes: &[Episode], video_id: &str) -> Option<u32> {
    let regular = || episodes.iter().filter(|ep| ep.season != 0 && ep.numbered);
    let place = |episode: &Episode| (episode.season, episode.number);
    let target = place(regular().find(|episode| episode.id == video_id)?);
    let before: std::collections::BTreeSet<_> =
        regular().map(place).filter(|at| *at < target).collect();
    // Every earlier season, and this one up to the target, must count 1, 2, 3 without a gap.
    for season in 1..=target.0 {
        let numbers = || {
            before
                .range((season, 0)..=(season, u32::MAX))
                .map(|at| at.1)
        };
        let last = if season == target.0 {
            target.1.checked_sub(1)?
        } else {
            numbers().next_back()?
        };
        if !numbers().eq(1..=last) {
            return None;
        }
    }
    u32::try_from(before.len() + 1).ok()
}

/// The episode after `video_id` in watch order, crossing seasons and skipping any not
/// out by `today` (`YYYY-MM-DD`, see [`Airing`]). Specials (season 0) are only followed by other specials.
pub fn next_after<'a>(episodes: &'a [Episode], video_id: &str, today: &str) -> Option<&'a Episode> {
    let mut ordered: Vec<_> = episodes.iter().collect();
    ordered.sort_by_key(|episode| (episode.season == 0, episode.season, episode.number));
    let current = ordered.iter().position(|episode| episode.id == video_id)?;
    let special = ordered[current].season == 0;
    let airing = Airing::on(episodes, today);
    ordered[current + 1..]
        .iter()
        .copied()
        .filter(|episode| (episode.season == 0) == special)
        .find(|episode| airing.aired(episode))
}

/// Sanitized fields needed by film cards and the Film screen.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FilmDetails {
    /// Opaque addon film ID.
    pub id: String,
    /// The item's own type, which may differ from the type of the catalog that listed it.
    #[serde(default)]
    pub kind: Kind,
    /// Display name.
    pub name: String,
    /// Original-language title, when the addon supplies one.
    #[serde(default)]
    pub original_name: Option<String>,
    /// Year or release information supplied by the addon.
    pub release_info: Option<String>,
    /// `YYYY-MM-DD` release date, when the addon gives one.
    #[serde(default)]
    pub released: Option<String>,
    /// Display runtime supplied by the addon.
    pub runtime: Option<String>,
    /// Genre names.
    pub genres: Vec<String>,
    /// Plot description.
    pub description: Option<String>,
    /// Directors, when provided by metadata fields or links.
    pub director: Vec<String>,
    /// Origin country supplied by the addon, when available.
    #[serde(default)]
    pub origin_country: Option<String>,
    /// Cast, when provided by metadata fields or links.
    pub cast: Vec<String>,
    /// Cast and crew with photos, when a TMDB-backed addon sends them.
    #[serde(default)]
    pub people: Vec<crate::credits::Person>,
    /// HTTPS poster URL.
    pub poster: Option<Url>,
    /// HTTPS background URL.
    pub background: Option<Url>,
    /// HTTPS logo URL.
    pub logo: Option<Url>,
    /// IMDb rating supplied by the addon.
    pub imdb_rating: Option<String>,
    /// HTTP(S) links only.
    pub links: Vec<Link>,
    /// Episodes in watch order, specials last. Only details fetches fill this.
    #[serde(default)]
    pub episodes: Vec<Episode>,
}

/// Adds to `film` the credits `other`, a second listing of the same title, has and it lacks.
/// `film` is only copied when there is something to add.
pub fn merge_credits(film: &mut Cow<'_, FilmDetails>, other: &FilmDetails) {
    for (at, name) in other.director.iter().enumerate() {
        if !has_name(&film.director, name) && !has_name(&other.director[..at], name) {
            film.to_mut().director.push(name.clone());
        }
    }
    for name in &other.cast {
        if !has_name(&film.cast, name) {
            film.to_mut().cast.push(name.clone());
        }
    }
    for person in &other.people {
        let key = fold_name(&person.name);
        let had = film
            .people
            .iter()
            .position(|had| had.role == person.role && fold_name(&had.name) == key);
        match had {
            Some(at) if film.people[at].photo.is_none() && person.photo.is_some() => {
                film.to_mut().people[at].photo.clone_from(&person.photo);
            }
            Some(_) => {}
            None => film.to_mut().people.push(person.clone()),
        }
    }
    for link in &other.links {
        if !film.links.contains(link) {
            film.to_mut().links.push(link.clone());
        }
    }
}

fn has_name(names: &[String], name: &str) -> bool {
    let key = fold_name(name);
    names.iter().any(|had| fold_name(had) == key)
}

impl FilmDetails {
    fn year(&self) -> Option<i32> {
        self.release_info.as_deref()?.get(..4)?.parse().ok()
    }
}

/// Today as `YYYY-MM-DD`, which compares as text with the dates addons send.
pub fn today() -> String {
    Utc::now().format("%F").to_string()
}

/// Keep what can be watched: an exact date decides, then a year, which only proves anything
/// once it is a later one. A film with neither goes too, unless nothing in the list has one,
/// since then the addon just doesn't send them. Festival pages skip this: a screened film
/// belongs there even while its general release is ahead.
pub fn only_released(films: &mut Vec<FilmDetails>) {
    let now = Utc::now();
    let today = now.format("%F").to_string();
    let dated = films
        .iter()
        .any(|film| film.released.is_some() || film.year().is_some());
    films.retain(|film| match (&film.released, film.year()) {
        (Some(date), _) => *date <= today,
        (None, Some(year)) => year <= now.year(),
        (None, None) => !dated,
    });
}

/// A catalog page and the installation that actually supplied it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Page {
    /// Source catalog; may differ from the requested catalog after fallback.
    pub catalog: CatalogRef,
    /// At most 200 usable cards.
    pub items: Vec<FilmDetails>,
    /// Raw source offset for the next request, before unusable cards are removed.
    #[serde(default)]
    pub next_skip: usize,
    /// Whether the source supports skip paging and returned a nonempty page.
    #[serde(default)]
    pub has_more: bool,
}

/// Display fields preserved before Stremio discards legacy preview properties.
#[derive(Clone, Default)]
pub struct PreviewCredits {
    /// Opaque movie identifier.
    pub id: String,
    /// Bounded director names.
    pub director: Vec<String>,
    /// Bounded origin country.
    pub country: Option<String>,
    /// Bounded original-language title.
    pub original_name: Option<String>,
}

/// Sanitized failures; never retain transport URLs, response bodies or raw errors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailureKind {
    /// Network is unavailable; cached data may precede this event.
    Offline,
    /// A reachable source failed.
    Network,
    /// The source asked for fewer requests (HTTP 429). Not retried at once.
    RateLimited,
    /// A source exceeded its deadline.
    Timeout,
    /// Invalid JSON, wrong resource shape or no usable catalog items.
    InvalidResponse,
    /// Response exceeds 8 MiB.
    TooLarge,
    /// Invalid film ID or installation identity.
    InvalidInput,
    /// Reading or writing storage failed.
    Storage,
}

impl fmt::Display for FailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for FailureKind {}

/// Cache-first resource delivery, followed by a replacement or retryable error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResourceEvent<T> {
    /// Previously stored value, emitted before any request.
    CacheHit(T),
    /// Newly fetched replacement.
    Fresh(T),
    /// Sanitized terminal error; retry by calling again.
    Failed(FailureKind),
}

/// Home catalog events.
pub type CatalogStream = Pin<Box<dyn Stream<Item = ResourceEvent<Page>> + Send>>;
/// Film metadata events.
pub type DetailsStream = Pin<Box<dyn Stream<Item = ResourceEvent<FilmDetails>> + Send>>;
/// Search snapshots, including in-place metadata enrichment.
pub type SearchStream = Pin<Box<dyn Stream<Item = ResourceEvent<Vec<FilmDetails>>> + Send>>;

/// A playable core stream and bounded display fields. Debug output is redacted.
#[derive(Clone, Eq, PartialEq)]
pub struct StreamSource {
    /// Complete core playback source and behavior hints; may contain secrets.
    pub stream: CoreStream,
    /// Display name.
    pub name: Option<String>,
    /// Display title (the core aliases title to description).
    pub title: Option<String>,
    /// Display description.
    pub description: Option<String>,
}

impl fmt::Debug for StreamSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StreamSource { .. }")
    }
}

/// A subtitle file an addon offers, from its `subtitles` resource or inside a stream.
/// Debug output is redacted: the URL can carry addon credentials.
#[derive(Clone, Eq, PartialEq)]
pub struct SubtitleSource {
    /// An `http(s)` file URL.
    pub url: url::Url,
    /// Language as the addon names it, usually ISO 639-2 ("eng").
    pub lang: String,
    /// Display name of the addon that offered it.
    pub addon: String,
}

impl fmt::Debug for SubtitleSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SubtitleSource {{ lang: {:?}, .. }}", self.lang)
    }
}

/// Subtitle files as the addons answer, ending once each has answered or run out of time.
pub type SubtitlesStream = Pin<Box<dyn Stream<Item = Vec<SubtitleSource>> + Send>>;

/// One addon's isolated stream result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StreamState {
    /// At most 200 playable streams.
    Ready(Vec<StreamSource>),
    /// The addon recognizes the film but supplies no streams.
    Empty,
    /// This addon failed without discarding other groups.
    Failed(FailureKind),
}

/// Stream results belonging to a single installation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StreamGroup {
    /// Local installation identity.
    pub addon: AddonKey,
    /// Addon display name.
    pub name: String,
    /// Whether these came inside an episode's metadata instead of from the addon's stream
    /// resource. An addon can supply both, so its key alone doesn't tell the two groups apart.
    pub embedded: bool,
    /// Isolated result.
    pub state: StreamState,
}

/// Account-ordered stream results, separate from metadata delivery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StreamsEvent {
    /// No installed stream resource recognizes this film.
    NoSources,
    /// Results in account order, including isolated failures. Sent each time an addon answers
    /// with something playable, holding the addons heard from so far, and once all have.
    /// Shared, so passing an answer on to another reader never copies its rows.
    Groups(Arc<Vec<StreamGroup>>),
    /// [`Self::Groups`] when every addon still to answer is late. Those stand as timed out so a
    /// reader can say so, but are still being asked: a late answer comes as another event.
    Slow(Arc<Vec<StreamGroup>>),
    /// Invalid input or offline failure.
    Failed(FailureKind),
}

/// Uncached stream delivery; call again to retry expired links or failures.
pub type StreamsStream = Pin<Box<dyn Stream<Item = StreamsEvent> + Send>>;

/// How long the background check waits for an addon's manifest. Longer than the connection
/// limit, so a connection that never opens is told apart from a server that's slow to answer.
pub const HEALTH_DEADLINE: std::time::Duration = std::time::Duration::from_secs(20);

/// Whether an addon's server answers, from this machine's network.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Health {
    Reachable,
    /// No connection, or one that never finished opening: down, or blocked by this network.
    Unreachable,
    /// Connected but didn't answer in time.
    Slow,
    /// Answered with an error status.
    Failing,
}

/// What a subtitle addon is told about the file that plays (Stremio's `videoHash`,
/// `videoSize` and `filename` extras).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VideoFile {
    /// The OpenSubtitles hash: 16 lowercase hex digits ([`opensubtitles_hash`]).
    pub hash: Option<String>,
    /// Bytes.
    pub size: Option<u64>,
    /// The file's own name, without any folder.
    pub filename: Option<String>,
}

impl VideoFile {
    /// The extras, in the order Stremio sends them; a hash that isn't one is left out.
    pub(crate) fn extra(&self) -> Vec<stremio_core::types::addon::ExtraValue> {
        let hash = self
            .hash
            .as_ref()
            .filter(|hash| hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
        let filename = self
            .filename
            .as_ref()
            .filter(|name| !name.is_empty() && name.len() <= 512 && !name.contains(['/', '\\']));
        [
            ("videoHash", hash.cloned()),
            (
                "videoSize",
                self.size
                    .filter(|size| *size > 0)
                    .map(|size| size.to_string()),
            ),
            ("filename", filename.cloned()),
        ]
        .into_iter()
        .filter_map(|(name, value)| {
            value.map(|value| stremio_core::types::addon::ExtraValue {
                name: name.into(),
                value,
            })
        })
        .collect()
    }
}

/// Bytes the OpenSubtitles hash reads from each end of a file.
pub const HASH_CHUNK: usize = 64 * 1024;

/// The OpenSubtitles hash of a file of `size` bytes whose first and last [`HASH_CHUNK`] bytes
/// are `head` and `tail`: the size plus every little-endian 64-bit word of both, wrapping.
/// `None` for a file too small to have both ends.
pub fn opensubtitles_hash(size: u64, head: &[u8], tail: &[u8]) -> Option<String> {
    if size < HASH_CHUNK as u64 || head.len() != HASH_CHUNK || tail.len() != HASH_CHUNK {
        return None;
    }
    let sum = |bytes: &[u8]| {
        bytes.as_chunks::<8>().0.iter().fold(0u64, |sum, word| {
            sum.wrapping_add(u64::from_le_bytes(*word))
        })
    };
    Some(format!(
        "{:016x}",
        size.wrapping_add(sum(head)).wrapping_add(sum(tail))
    ))
}
