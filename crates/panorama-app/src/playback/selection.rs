use super::traits::Traits;
use crate::{
    party::copies::is_party_only,
    performance::{Profile, Taste},
};
use panorama_core::addons::{FilmDetails, StreamGroup, StreamSource, StreamState};
use std::sync::Arc;
use url::Url;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SourceRef {
    pub group: usize,
    pub stream: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum StartMode {
    #[default]
    Restart,
    Resume(f64),
}

impl StartMode {
    pub fn seconds(self) -> f64 {
        match self {
            Self::Resume(seconds) if seconds.is_finite() => seconds.max(0.0),
            _ => 0.0,
        }
    }
}

#[derive(Clone)]
pub struct PlaybackSelection {
    pub film: FilmDetails,
    /// What is playing: the film's own id, or an episode's.
    pub video_id: String,
    /// Shared with the lookup they came from; `Arc::make_mut` copies them on a change.
    pub groups: Arc<Vec<StreamGroup>>,
    pub source: SourceRef,
    pub start: StartMode,
    pub meta_base: Option<Url>,
    /// The addons' subtitle files for the film, when the lookup finished before Play.
    pub subtitles: Vec<panorama_core::addons::SubtitleSource>,
    /// The lookup still in flight when Play started; its files join the play as they arrive.
    pub late_subtitles: Option<SubtitleLookup>,
}

/// The addons' subtitle lookup for a film, shared by the film page and the player.
pub type SubtitleLookup = futures::future::Shared<
    futures::future::BoxFuture<'static, Vec<panorama_core::addons::SubtitleSource>>,
>;

impl PlaybackSelection {
    pub fn selected(&self) -> Option<&StreamSource> {
        match &self.groups.get(self.source.group)?.state {
            StreamState::Ready(streams) => streams.get(self.source.stream),
            _ => None,
        }
    }

    /// A film no catalog knows, with `stream` as its only source. `addon` names none that is
    /// installed, so the play never reaches the account's library or Continue Watching.
    pub fn on_its_own(
        id: String,
        name: &str,
        addon: &'static str,
        label: &str,
        stream: serde_json::Value,
    ) -> Option<Self> {
        let film: FilmDetails = serde_json::from_value(serde_json::json!({
            "id": id,
            "kind": "movie",
            "name": name,
            "release_info": null,
            "runtime": null,
            "genres": [],
            "description": null,
            "director": [],
            "cast": [],
            "poster": null,
            "background": null,
            "logo": null,
            "imdb_rating": null,
            "links": [],
        }))
        .ok()?;
        let group = StreamGroup {
            addon: serde_json::from_value(addon.into()).ok()?,
            name: label.into(),
            state: StreamState::Ready(vec![StreamSource {
                stream: serde_json::from_value(stream).ok()?,
                name: Some(label.into()),
                title: Some(name.into()),
                description: None,
            }]),
        };
        Some(Self {
            film,
            video_id: id,
            groups: Arc::new(vec![group]),
            source: SourceRef::default(),
            start: StartMode::Restart,
            meta_base: None,
            subtitles: vec![],
            late_subtitles: None,
        })
    }
}

impl std::fmt::Debug for PlaybackSelection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlaybackSelection")
            .field("source", &self.source)
            .field("start", &self.start)
            .finish_non_exhaustive()
    }
}

/// The source a film or episode last played from, so a resume opens the same release: a
/// torrent by its hash and file, anything else by the labels the addon printed for it. It may
/// also keep the stream itself for a few hours ([`SavedLink`]), so a resume starts before any
/// addon answers.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LastSource {
    addon: String,
    /// `infoHash:fileIdx` for a torrent.
    torrent: Option<String>,
    label: String,
    binge_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link: Option<SavedLink>,
}

/// The stream a video last played, as its addon gave it. A debrid link carries the account's
/// token, so this is never printed, never leaves this computer, lives in the store's `meta:`
/// rows that signing out deletes, and is used only while young: links expire, and an old one
/// would only cost a failed open before the lookup.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct SavedLink {
    stream: serde_json::Value,
    name: Option<String>,
    title: Option<String>,
    description: Option<String>,
    /// Unix milliseconds when the addon gave it; playing it again doesn't renew it.
    saved_ms: i64,
}

impl std::fmt::Debug for SavedLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SavedLink(..)")
    }
}

/// How long a saved web link is tried first: debrid links outlive this, and a resume within an
/// evening is the case it serves.
const LINK_LIFE_MS: i64 = 3 * 60 * 60 * 1000;
/// A torrent never expires, but its swarm and the addon's answer change over days.
const TORRENT_LIFE_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// The name of the group a saved link plays from.
pub const SAVED_GROUP: &str = "Last played";

impl LastSource {
    /// What is playing in `selection`, if anything is.
    pub fn of(selection: &PlaybackSelection) -> Option<Self> {
        let group = selection.groups.get(selection.source.group)?;
        Some(Self::from_stream(
            group.addon.as_str(),
            selection.selected()?,
        ))
    }

    fn from_stream(addon: &str, source: &StreamSource) -> Self {
        let value = serde_json::to_value(&source.stream).unwrap_or_default();
        let torrent = value["infoHash"].as_str().map(|hash| {
            format!(
                "{}:{}",
                hash.to_lowercase(),
                value["fileIdx"].as_u64().unwrap_or(0)
            )
        });
        Self {
            addon: addon.to_owned(),
            torrent,
            label: label(source),
            binge_group: source.stream.behavior_hints.binge_group.clone(),
            link: None,
        }
    }

    /// Whether it came with a party, so it is someone else's and must not be kept.
    pub fn is_party_only(&self) -> bool {
        is_party_only(&self.addon)
    }

    /// What plays in `selection`, with the stream itself kept for the next resume. A link that
    /// `previous` already held keeps its age. `None` for a copy that came with a party: the
    /// link is someone else's.
    pub fn with_link(
        selection: &PlaybackSelection,
        previous: Option<&Self>,
        now_ms: i64,
    ) -> Option<Self> {
        let mut source = Self::of(selection)?;
        if source.is_party_only() {
            return None;
        }
        let selected = selection.selected()?;
        let stream = serde_json::to_value(&selected.stream).ok()?;
        let saved_ms = previous
            .and_then(|previous| previous.link.as_ref())
            .filter(|link| link.stream == stream)
            .map_or(now_ms, |link| link.saved_ms);
        source.link = Some(SavedLink {
            stream,
            name: selected.name.clone(),
            title: selected.title.clone(),
            description: selected.description.clone(),
            saved_ms,
        });
        Some(source)
    }

    /// The saved stream as a group of its own, while it is young enough to try. It goes by its
    /// addon's key, so a link that has expired refreshes through that addon like any other.
    pub fn pinned(&self, now_ms: i64) -> Option<StreamGroup> {
        // Links lent for a party were saved once, and may still be in the store.
        let link = self.link.as_ref().filter(|_| !self.is_party_only())?;
        let life = if self.torrent.is_some() {
            TORRENT_LIFE_MS
        } else {
            LINK_LIFE_MS
        };
        let age = now_ms.checked_sub(link.saved_ms)?;
        if !(0..life).contains(&age) {
            return None;
        }
        Some(StreamGroup {
            addon: serde_json::from_value(self.addon.clone().into()).ok()?,
            name: SAVED_GROUP.into(),
            state: StreamState::Ready(vec![StreamSource {
                stream: serde_json::from_value(link.stream.clone()).ok()?,
                name: link.name.clone(),
                title: link.title.clone(),
                description: link.description.clone(),
            }]),
        })
    }

    /// The same stream among `groups`, if its addon still offers it: by torrent, then by label,
    /// as debrid links change on every lookup while their labels hold.
    pub fn find(&self, groups: &[StreamGroup]) -> Option<SourceRef> {
        let ranked = ranked(groups);
        let candidates = || {
            ranked.iter().filter_map(|&at| {
                let group = groups.get(at.group)?;
                let StreamState::Ready(streams) = &group.state else {
                    return None;
                };
                (group.addon.as_str() == self.addon).then(|| (at, streams.get(at.stream)))
            })
        };
        let same = |at: SourceRef, source: Option<&StreamSource>| {
            source.map(|source| (at, Self::from_stream(&self.addon, source)))
        };
        candidates()
            .filter_map(|(at, source)| same(at, source))
            .find(|(_, other)| self.torrent.is_some() && other.torrent == self.torrent)
            .or_else(|| {
                candidates()
                    .filter_map(|(at, source)| same(at, source))
                    .find(|(_, other)| other.label == self.label)
            })
            .map(|(at, _)| at)
    }

    /// [`Self::find`], unless the user has since hidden that kind of source.
    pub fn resumes(&self, groups: &[StreamGroup], taste: &Taste) -> Option<SourceRef> {
        let at = self.find(groups)?;
        let StreamState::Ready(streams) = &groups.get(at.group)?.state else {
            return None;
        };
        taste.sources.resumes(streams.get(at.stream)?).then_some(at)
    }

    /// The best stream from the same release, when the stream itself is gone.
    pub fn release(&self, groups: &[StreamGroup], taste: &Taste) -> Option<SourceRef> {
        binge_source(groups, self.binge_group.as_deref()?, taste)
    }
}

fn label(source: &StreamSource) -> String {
    [&source.name, &source.title, &source.description]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The best of [`ranked`].
#[cfg(test)]
pub fn first_source(groups: &[StreamGroup]) -> Option<SourceRef> {
    ranked(groups).first().copied()
}

/// The source to start with when nothing was chosen: the best [`recommended`] one, unless it is
/// a direct link that exceeds the recent budget and the user set no order of their own. A source
/// whose bitrate is neither printed nor known from its size and length is not demoted.
pub fn automatic(groups: &[StreamGroup], taste: &Taste) -> Option<SourceRef> {
    let choices = recommended(groups, taste);
    let budget =
        (taste.budget).filter(|_| taste.sources.order == super::source_prefs::Order::Recommended);
    match budget {
        Some(limit) => within_budget(groups, choices, limit, taste.seconds),
        None => choices.first().copied(),
    }
}

fn within_budget(
    groups: &[StreamGroup],
    choices: Vec<SourceRef>,
    limit: f64,
    seconds: Option<f64>,
) -> Option<SourceRef> {
    let mut choices = choices.into_iter();
    let best = choices.next()?;
    let bitrate = |at: SourceRef| {
        let StreamState::Ready(streams) = &groups[at.group].state else {
            return None;
        };
        let source = &streams[at.stream];
        if !matches!(
            super::source::resolve(source),
            Ok(super::source::ResolvedSource::Http(_))
        ) {
            return None;
        }
        [&source.description, &source.title, &source.name]
            .into_iter()
            .flatten()
            .find_map(|label| label_mbps(label))
            .or_else(|| Some(mbps(super::source_prefs::size_gb(source)?.into(), seconds?)))
    };
    let waits = |at: SourceRef| match &groups[at.group].state {
        StreamState::Ready(streams) => ready(&streams[at.stream]) == Some(false),
        _ => true,
    };
    let may_wait = waits(best);
    let mut fallback = best;
    if let Some(mut lowest) = bitrate(best)
        && lowest > limit
    {
        for at in choices {
            // A lighter file the provider has yet to fetch starts later than a heavy one it has.
            if waits(at) && !may_wait {
                continue;
            }
            let Some(rate) = bitrate(at) else { continue };
            if rate <= limit {
                return Some(at);
            }
            if rate < lowest {
                lowest = rate;
                fallback = at;
            }
        }
    }
    Some(fallback)
}

/// The average bitrate of a file of `gb` that plays `seconds`.
fn mbps(gb: f64, seconds: f64) -> f64 {
    gb * 8.0 * 1024.0_f64.powi(3) / 1e6 / seconds
}

fn label_mbps(label: &str) -> Option<f64> {
    for unit in ["Mbps", "mbps", "Mb/s", "Mbit/s", "ᴹᵇᵖˢ"] {
        if let Some((prefix, suffix)) = label.split_once(unit)
            && !suffix.starts_with(char::is_alphanumeric)
        {
            let number = prefix
                .trim_end()
                .rsplit(|c: char| !c.is_ascii_digit() && c != '.' && c != ',')
                .next()?;
            if let Ok(rate) = number.replace(',', ".").parse::<f64>()
                && (0.1..=1000.).contains(&rate)
            {
                return Some(rate);
            }
        }
    }
    None
}

/// The best stream in an addon's binge group, so an episode continues the last one's release.
pub fn binge_source(groups: &[StreamGroup], group: &str, taste: &Taste) -> Option<SourceRef> {
    recommended(groups, taste).into_iter().find(|source| {
        match groups.get(source.group).map(|item| &item.state) {
            Some(StreamState::Ready(streams)) => streams.get(source.stream).is_some_and(|item| {
                item.stream.behavior_hints.binge_group.as_deref() == Some(group)
            }),
            _ => false,
        }
    })
}

/// Every playable stream, most reliable first: direct links the provider has ready, then
/// torrents by seeders and links still to be fetched, with
/// 1080p ahead of 4K unless the 4K stream is healthy, heavy files pushed down and dead
/// torrents last. Ties keep the account's addon order.
pub fn ranked(groups: &[StreamGroup]) -> Vec<SourceRef> {
    ordered(groups, |source, direct| {
        Some(score(source, direct, None, None))
    })
}

/// [`ranked`], moved by what this computer plays well. Reliability still comes first: no
/// preference lifts a dead torrent, or puts a torrent above a direct link that [`ranked`]
/// puts ahead of it (an oversized link can already sit below a torrent there). The user's own
/// order and filters, when they set any, come before all of it.
pub fn recommended(groups: &[StreamGroup], taste: &Taste) -> Vec<SourceRef> {
    ordered(groups, |source, direct| {
        let prefs = &taste.sources;
        let score = score(source, direct, taste.seconds, taste.budget)
            + preference(Traits::of(source), taste);
        prefs
            .keeps(source)
            .then(|| prefs.rank(source, direct, score))
    })
}

/// Points for or against a source on this computer. A trait the label leaves out, or support
/// the system doesn't report, counts neither way, except that Compatibility avoids 4K unless
/// it is known to be decoded in hardware.
fn preference(video: Traits, taste: &Taste) -> i32 {
    let decodes = (video.codec).and_then(|codec| taste.decoders.decodes(codec, video.ten_bit));
    let light = taste.profile == Profile::Compatibility;
    let mut points = match decodes {
        Some(false) if video.is_4k() => -400,
        Some(false) if light && video.height.is_some_and(|height| height >= 1080) => -120,
        _ => 0,
    };
    if light {
        if video.is_4k() {
            points -= if decodes == Some(true) { 60 } else { 200 };
        }
        // Mapping HDR down to an SDR screen is work a slow GPU can skip.
        if video.hdr == Some(true) && taste.hdr != Some(true) {
            points -= 150;
        }
    }
    if taste.profile == Profile::High
        && video.is_4k()
        && video.hdr == Some(true)
        && decodes == Some(true)
        && taste.hdr == Some(true)
    {
        points += 60;
    }
    if taste.strained.iter().any(|slow| video.as_heavy_as(slow)) {
        points -= 300;
    }
    points.max(-500)
}

/// Every playable source `rank` keeps, highest first. It is given whether the source is a
/// direct link.
fn ordered<R: Ord>(
    groups: &[StreamGroup],
    rank: impl Fn(&StreamSource, bool) -> Option<R>,
) -> Vec<SourceRef> {
    let rank = &rank;
    let mut scored = groups
        .iter()
        .enumerate()
        .filter_map(|(group, item)| match &item.state {
            StreamState::Ready(streams) => Some((group, streams)),
            _ => None,
        })
        .flat_map(|(group, streams)| {
            streams
                .iter()
                .enumerate()
                .filter_map(move |(stream, source)| {
                    let resolved = super::source::resolve(source).ok()?;
                    let direct = matches!(resolved, super::source::ResolvedSource::Http(_));
                    let rank = rank(source, direct)?;
                    Some((rank, SourceRef { group, stream }))
                })
        })
        .collect::<Vec<_>>();
    scored.sort_by(|(a, _), (b, _)| b.cmp(a));
    scored.into_iter().map(|(_, source)| source).collect()
}

/// Bitrates that count against a source, and more against it, and the most a 4K one may have to
/// go ahead of 1080p. For a two-hour film they are 20, 40 and 30 GB.
const HEAVY_MBPS: f64 = 23.9;
const HEAVIEST_MBPS: f64 = 47.8;
const HEAVY_4K_MBPS: f64 = 35.8;

/// Reliability score from what addons print in a stream's labels (for example
/// "2160p … 👤 140 💾 4.1 GB"). Unknown fields score as middling, never as best. What makes a file
/// heavy is its bitrate: `seconds` is how long it plays, two hours when unknown. A direct link
/// within `budget`, the Mbps the connection was measured to sustain, is not marked down for it,
/// short of the heaviest.
fn score(source: &StreamSource, direct: bool, seconds: Option<f64>, budget: Option<f64>) -> i32 {
    let text = [&source.name, &source.title, &source.description]
        .into_iter()
        .flatten()
        .map(|text| text.to_uppercase())
        .collect::<Vec<_>>()
        .join(" ");
    let seeders = after(&text, "👤").map(|value| value as u32);
    let rate =
        super::source_prefs::size_gb(source).map(|gb| mbps(gb.into(), seconds.unwrap_or(7200.0)));
    let fits = direct
        && rate
            .zip(budget)
            .is_some_and(|(rate, budget)| rate <= budget.min(HEAVIEST_MBPS));
    let transport = match (direct, seeders) {
        (true, _) if ready(source) == Some(false) => 0,
        (true, _) => 1000,
        (false, Some(0)) => -10_000,
        (false, Some(seeders)) => seeders.min(200) as i32 * 2,
        (false, None) => 60,
    };
    let healthy = direct || seeders.is_some_and(|seeders| seeders >= 100);
    let resolution = if text.contains("2160P") || text.contains("4K") || text.contains("UHD") {
        if healthy && (fits || rate.is_none_or(|rate| rate <= HEAVY_4K_MBPS)) {
            350
        } else {
            120
        }
    } else if text.contains("1080P") {
        300
    } else if text.contains("720P") {
        200
    } else if text.contains("480P") || text.contains("360P") {
        50
    } else {
        150
    };
    let weight = match rate {
        _ if fits => 0,
        Some(rate) if rate > HEAVIEST_MBPS => -300,
        Some(rate) if rate > HEAVY_MBPS => -150,
        _ => 0,
    };
    transport + resolution + weight
}

/// Whether the provider already has the file, from the mark addons print beside its name
/// ("[TB⚡]", "[RD+]" against "[TB⏳]", "[RD download]"); `None` without one. Only the name is
/// read: a description may use the same symbols for a running time or a speed.
pub fn ready(source: &StreamSource) -> Option<bool> {
    let name = source.name.as_ref()?.to_uppercase();
    let marked = |marks: &[&str]| marks.iter().any(|mark| name.contains(mark));
    if marked(&["⏳", "UNCACHED", " DOWNLOAD]"]) {
        Some(false)
    } else {
        marked(&["⚡", "CACHED", "+]"]).then_some(true)
    }
}

/// Whether the labels count no seeders at all.
pub(super) fn dead(source: &StreamSource) -> bool {
    [&source.name, &source.title, &source.description]
        .into_iter()
        .flatten()
        .any(|label| after(label, "👤") == Some(0.0))
}

/// The number printed after `marker`, as in "👤 140" or "💾 4.1 GB".
fn after(text: &str, marker: &str) -> Option<f32> {
    let rest = text.split_once(marker)?.1.trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

#[cfg(test)]
#[path = "selection_property_tests.rs"]
mod property_tests;

#[cfg(test)]
mod ranking {
    use super::*;
    use crate::performance::Decoders;
    use panorama_core::addons::AddonKey;

    #[test]
    fn automatic_quality_preserves_the_best_viable_direct_release() {
        let sources = groups(vec![vec![
            link("4K 45 Mbps"),
            link("4K 16.2 ᴹᵇᵖˢ"),
            link("1080p 8 Mb/s"),
            torrent('a', "720p 2 Mbps"),
        ]]);
        let within =
            |groups: &[StreamGroup], limit| within_budget(groups, ranked(groups), limit, None);
        assert_eq!(automatic(&sources, &Taste::default()), Some(at(0, 0)));
        assert_eq!(within(&sources, 20.), Some(at(0, 1)));
        assert_eq!(within(&sources, 12.), Some(at(0, 2)));
        assert_eq!(within(&sources, 4.), Some(at(0, 2)));
        assert_eq!(label_mbps("16,2 Mbps"), Some(16.2));
        assert_eq!(label_mbps("2160p 24 GB 8 MB/s"), None);
        let unknown = groups(vec![vec![link("4K"), link("720p 4 Mbps")]]);
        assert_eq!(within(&unknown, 8.), Some(at(0, 0)));
    }

    #[test]
    fn a_budget_never_trades_a_ready_link_for_one_still_to_be_fetched() {
        let named = |name: &str, label: &str| StreamSource {
            name: Some(name.into()),
            ..link(label)
        };
        let pick = |first: &str| {
            let sources = groups(vec![vec![
                named(first, "1080p 💾 12 GB"),
                named("[RD download]", "1080p 💾 4 GB"),
            ]]);
            within_budget(&sources, vec![at(0, 0), at(0, 1)], 10.0, Some(7200.0))
        };
        assert_eq!(pick("[RD+]"), Some(at(0, 0)));
        assert_eq!(pick("[RD download]"), Some(at(0, 1)));
    }

    #[test]
    fn an_episode_is_weighed_by_its_own_file_not_its_season() {
        let mut episode = link("1080p 💾 40 GB");
        episode.stream.behavior_hints.video_size = Some(1 << 30);
        let sources = groups(vec![vec![link("1080p 💾 9 GB"), episode]]);
        let taste = Taste {
            seconds: Some(1200.0),
            ..Default::default()
        };
        assert_eq!(recommended(&sources, &taste)[0], at(0, 1));
    }

    #[test]
    fn a_source_is_heavy_for_its_length_not_its_size() {
        let sources = groups(vec![vec![
            link("1080p 💾 25 GB"),
            link("1080p 💾 5 GB"),
            link("2160p 💾 34 GB"),
        ]]);
        let first = |minutes: Option<f64>, budget| {
            let taste = Taste {
                seconds: minutes.map(|minutes| minutes * 60.0),
                budget,
                ..Default::default()
            };
            automatic(&sources, &taste)
        };
        // Two hours, also when the length is unknown: only the small file is light.
        assert_eq!(first(None, None), Some(at(0, 1)));
        assert_eq!(first(Some(120.0), None), Some(at(0, 1)));
        // Over three and a half hours the 4K one is 23 Mbps.
        assert_eq!(first(Some(210.0), None), Some(at(0, 2)));
        // Two hours again, on a connection measured to carry the 4K one's 41 Mbps, only the
        // first one's 30, or neither.
        assert_eq!(first(Some(120.0), Some(60.0)), Some(at(0, 2)));
        assert_eq!(first(Some(120.0), Some(35.0)), Some(at(0, 0)));
        assert_eq!(first(Some(120.0), Some(20.0)), Some(at(0, 1)));
        // An episode of 5 GB in 20 minutes is 36 Mbps, too much for a slow link, but lightest.
        assert_eq!(first(Some(20.0), Some(10.0)), Some(at(0, 1)));
    }

    fn torrent(hash: char, label: &str) -> StreamSource {
        source(
            serde_json::json!({ "infoHash": hash.to_string().repeat(40), "fileIdx": 0 }),
            label,
        )
    }

    fn link(label: &str) -> StreamSource {
        source(
            serde_json::json!({ "url": "https://cdn.test/film.mkv" }),
            label,
        )
    }

    pub(super) fn source(stream: serde_json::Value, label: &str) -> StreamSource {
        StreamSource {
            stream: serde_json::from_value(stream).unwrap(),
            name: Some("Addon".into()),
            title: Some(label.into()),
            description: Some(label.into()),
        }
    }

    pub(super) fn groups(groups: Vec<Vec<StreamSource>>) -> Vec<StreamGroup> {
        groups
            .into_iter()
            .enumerate()
            .map(|(index, streams)| StreamGroup {
                addon: serde_json::from_value::<AddonKey>(format!("addon#{index}").into()).unwrap(),
                name: format!("Addon {index}"),
                state: StreamState::Ready(streams),
            })
            .collect()
    }

    pub(super) fn at(group: usize, stream: usize) -> SourceRef {
        SourceRef { group, stream }
    }

    #[test]
    fn a_source_the_provider_still_has_to_fetch_waits_behind_the_ready_ones() {
        let named = |name: &str, label: &str| StreamSource {
            name: Some(name.into()),
            ..link(label)
        };
        let sources = groups(vec![vec![
            named("[TB⏳] AIOStreams 2160p", "2160p"),
            named("[TB⚡] AIOStreams 720p", "720p"),
            named("[RD download] Torrentio", "1080p"),
            named("Addon", "480p ⏳ 2h 22m"),
        ]]);
        let order: Vec<_> = ranked(&sources).iter().map(|at| at.stream).collect();
        assert_eq!(order, [1, 3, 0, 2]);
    }

    #[test]
    fn a_seeded_1080p_torrent_beats_a_4k_remux_listed_first() {
        let groups = groups(vec![vec![
            torrent('a', "Film 2160p REMUX\n👤 12 💾 61.2 GB"),
            torrent('b', "Film 1080p WEB-DL\n👤 140 💾 4.1 GB"),
        ]]);
        assert_eq!(first_source(&groups), Some(at(0, 1)));
    }

    #[test]
    fn a_healthy_4k_torrent_may_lead() {
        let groups = groups(vec![vec![
            torrent('a', "Film 1080p\n👤 20 💾 3 GB"),
            torrent('b', "Film 2160p WEB-DL\n👤 400 💾 14 GB"),
        ]]);
        assert_eq!(first_source(&groups), Some(at(0, 1)));
    }

    fn best(labels: &[&str], taste: &Taste) -> String {
        let groups = groups(vec![labels.iter().map(|label| link(label)).collect()]);
        labels[recommended(&groups, taste)[0].stream].to_owned()
    }

    const ALL: Decoders = Decoders {
        h264: Some(true),
        hevc: Some(true),
        hevc_10bit: Some(true),
        vp9: Some(true),
        av1: Some(false),
    };

    #[test]
    fn knowing_nothing_about_the_computer_leaves_the_ranking_alone() {
        let groups = groups(vec![
            vec![
                torrent('a', "Film 2160p AV1 HDR\n👤 400 💾 14 GB"),
                torrent('b', "Film 1080p x264\n👤 20 💾 3 GB"),
            ],
            vec![link("Film 720p"), link("Film 2160p HEVC DV")],
        ]);
        assert_eq!(recommended(&groups, &Taste::default()), ranked(&groups));
    }

    #[test]
    fn a_playable_encode_beats_one_the_gpu_cannot_decode() {
        let taste = Taste {
            decoders: ALL,
            ..Default::default()
        };
        assert_eq!(
            best(&["Film 2160p AV1", "Film 1080p x264"], &taste),
            "Film 1080p x264"
        );
        assert_eq!(
            best(&["Film 2160p AV1", "Film 2160p HEVC"], &taste),
            "Film 2160p HEVC"
        );
        // An unlabelled codec and unreported support are both no evidence.
        assert_eq!(
            best(&["Film 2160p", "Film 1080p x264"], &taste),
            "Film 2160p"
        );
        assert_eq!(
            best(&["Film 2160p AV1", "Film 1080p x264"], &Taste::default()),
            "Film 2160p AV1"
        );
    }

    #[test]
    fn compatibility_weighs_decoding_and_not_resolution_alone() {
        let taste = Taste {
            profile: Profile::Compatibility,
            decoders: ALL,
            ..Default::default()
        };
        assert_eq!(
            best(&["Film 2160p HDR HEVC", "Film 1080p x264"], &taste),
            "Film 1080p x264"
        );
        // A 4K file the GPU decodes costs less than a 1080p one it can't.
        assert_eq!(
            best(&["Film 1080p AV1", "Film 2160p HEVC SDR"], &taste),
            "Film 2160p HEVC SDR"
        );
        let hdr = Taste {
            hdr: Some(true),
            ..taste
        };
        assert_eq!(
            best(&["Film 2160p", "Film 1080p HDR HEVC"], &hdr),
            "Film 1080p HDR HEVC"
        );
    }

    #[test]
    fn high_performance_prefers_4k_hdr_only_where_it_is_known_to_play() {
        let labels = ["Film 2160p HEVC SDR", "Film 2160p HEVC HDR"];
        let taste = |decoders, hdr| Taste {
            profile: Profile::High,
            decoders,
            hdr,
            ..Default::default()
        };
        assert_eq!(best(&labels, &taste(ALL, Some(true))), labels[1]);
        assert_eq!(best(&labels, &taste(ALL, None)), labels[0]);
        assert_eq!(
            best(&labels, &taste(Decoders::default(), Some(true))),
            labels[0]
        );
    }

    #[test]
    fn a_release_that_dropped_frames_gives_way_to_a_lighter_one() {
        let taste = Taste {
            strained: vec![Traits::parse("Film 2160p HEVC")],
            ..Default::default()
        };
        assert_eq!(
            best(&["Film 2160p HEVC", "Film 1080p HEVC"], &taste),
            "Film 1080p HEVC"
        );
        assert_eq!(best(&["Film 2160p HEVC"], &taste), "Film 2160p HEVC");
    }

    pub(super) fn playing(groups: Vec<StreamGroup>, at: SourceRef) -> LastSource {
        LastSource::from_stream(
            groups[at.group].addon.as_str(),
            match &groups[at.group].state {
                StreamState::Ready(streams) => &streams[at.stream],
                _ => unreachable!(),
            },
        )
    }

    fn debrid_selection(url: &str) -> PlaybackSelection {
        PlaybackSelection {
            film: crate::fixtures::details("tmdb:100").unwrap(),
            video_id: "tmdb:100".into(),
            groups: Arc::new(groups(vec![vec![source(
                serde_json::json!({ "url": url }),
                "[RD+] Film 1080p",
            )]])),
            source: at(0, 0),
            start: StartMode::Restart,
            meta_base: None,
            subtitles: vec![],
            late_subtitles: None,
        }
    }

    #[test]
    fn a_saved_link_is_tried_first_only_while_young_and_never_printed() {
        let hour = 60 * 60 * 1000;
        let selection = debrid_selection("https://rd.test/token-1/a.mkv");
        let saved = LastSource::with_link(&selection, None, 10 * hour).unwrap();
        assert!(!format!("{saved:?}").contains("token-1"));
        let group = saved.pinned(12 * hour).expect("two hours old");
        assert_eq!(group.name, SAVED_GROUP);
        assert_eq!(group.addon, selection.groups[0].addon);
        let StreamState::Ready(streams) = &group.state else {
            panic!("ready");
        };
        assert_eq!(streams[0], *selection.selected().unwrap());
        assert!(
            saved.pinned(13 * hour + 1).is_none(),
            "three hours is the limit"
        );
        assert!(saved.pinned(9 * hour).is_none(), "a clock set back");
    }

    #[test]
    fn playing_a_saved_link_again_does_not_renew_it() {
        let hour = 60 * 60 * 1000;
        let selection = debrid_selection("https://rd.test/token-1/a.mkv");
        let first = LastSource::with_link(&selection, None, 0).unwrap();
        let again = LastSource::with_link(&selection, Some(&first), 2 * hour).unwrap();
        assert!(again.pinned(3 * hour + 1).is_none());
        // A fresh link from the addon starts its own life.
        let fresh = debrid_selection("https://rd.test/token-2/a.mkv");
        let renewed = LastSource::with_link(&fresh, Some(&first), 2 * hour).unwrap();
        assert!(renewed.pinned(3 * hour + 1).is_some());
    }

    #[test]
    fn sources_saved_before_links_still_load() {
        let old = br#"{"addon":"a","torrent":null,"label":"Film","binge_group":null}"#;
        let last: LastSource = serde_json::from_slice(old).unwrap();
        assert!(last.pinned(0).is_none());
    }

    #[test]
    fn the_last_torrent_is_found_again_over_a_better_ranked_one() {
        let before = groups(vec![vec![
            torrent('a', "Film 1080p\n👤 900 💾 3 GB"),
            torrent('b', "Film 720p\n👤 5 💾 1 GB"),
        ]]);
        let last = playing(before, at(0, 1));
        // A later lookup lists it elsewhere, under a refreshed label.
        let after = groups(vec![vec![
            torrent('c', "Film 2160p\n👤 800 💾 9 GB"),
            torrent('a', "Film 1080p\n👤 950 💾 3 GB"),
            torrent('b', "Film 720p\n👤 6 💾 1 GB"),
        ]]);
        assert_eq!(first_source(&after), Some(at(0, 0)));
        assert_eq!(last.find(&after), Some(at(0, 2)));
    }

    #[test]
    fn a_debrid_link_is_found_by_its_label_when_its_url_changes() {
        let link_at = |url: &str, label: &str| source(serde_json::json!({ "url": url }), label);
        let last = playing(
            groups(vec![vec![link_at(
                "https://rd.test/token-1/a.mkv",
                "[RD+] Film 1080p",
            )]]),
            at(0, 0),
        );
        let after = groups(vec![vec![
            link_at("https://rd.test/token-2/b.mkv", "[RD+] Film 2160p"),
            link_at("https://rd.test/token-2/a.mkv", "[RD+] Film 1080p"),
        ]]);
        assert_eq!(last.find(&after), Some(at(0, 1)));
        let stored = serde_json::to_string(&last).unwrap();
        assert!(!stored.contains("token"), "{stored}");
    }

    #[test]
    fn a_resume_that_stops_waiting_for_its_drifted_link_starts_the_best_source() {
        use crate::playback::launch::Pick;
        let link_at = |url: &str, label: &str| source(serde_json::json!({ "url": url }), label);
        let last = playing(
            groups(vec![vec![link_at(
                "https://rd.test/token-1/a.mkv",
                "[RD+] Film 1080p\n👤 12",
            )]]),
            at(0, 0),
        );
        // The label now carries another seeder count, so the link is no longer recognised.
        let after = groups(vec![vec![link_at(
            "https://rd.test/token-2/a.mkv",
            "[RD+] Film 1080p\n👤 13",
        )]]);
        let taste = Taste::default();
        assert_eq!(Pick::Ranked.early(&after, Some(&last), &taste), None);
        assert_eq!(
            Pick::Ranked.after_wait(&after, Some(&last), &taste),
            Some(at(0, 0))
        );
        // The next episode keeps waiting for the release the last one played.
        let binge = Pick::Binge("addon|1080p|WEB".into());
        assert_eq!(binge.after_wait(&after, Some(&last), &taste), None);
    }
}
