use super::{
    facts::{Facts, GroupFacts, Reading, read, read_group},
    source_prefs::own_rank,
    torrent_ui::is_torrent,
    traits::{DynamicRange, Traits},
};
use crate::{
    party::copies::is_party_only,
    performance::{Profile, Taste},
};
use panorama_core::addons::{FilmDetails, StreamGroup, StreamSource, StreamState};
use std::{collections::HashMap, slice, sync::Arc};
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
    /// The addons' subtitle files for the film that were found before Play.
    pub subtitles: Vec<panorama_core::addons::SubtitleSource>,
    /// What the lookup had yet to find when Play started; its files join the play as they arrive.
    pub late_subtitles: Option<SubtitleLookup>,
}

/// The addons' subtitle lookup for a film, shared by the film page and the player. `None` once
/// every addon has answered or run out of time.
pub type SubtitleLookup =
    futures::future::Shared<futures::future::BoxFuture<'static, Option<SubtitleBatch>>>;

/// The next files of a [`SubtitleLookup`], and the lookup of those after them.
#[derive(Clone)]
pub struct SubtitleBatch {
    pub files: Vec<panorama_core::addons::SubtitleSource>,
    pub rest: SubtitleLookup,
}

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
            embedded: false,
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
    /// The file's own name and size in bytes, where the addon gives them. Labels carry seeders,
    /// ages and cache marks that change between lookups; these don't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file: Option<(String, u64)>,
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
    /// Local routing signature when the link was issued; web links are often IP-bound by
    /// providers and addons, so a route change (VPN, WARP, network switch) invalidates them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    route: Option<String>,
}

/// Local addresses the OS routing table picks for public destinations, without sending any
/// packets. Changes when a VPN/WARP tunnel turns on or off or the machine switches networks.
pub fn current_route() -> Option<String> {
    let probe = |bind: &str, dest: &str| {
        let socket = std::net::UdpSocket::bind(bind).ok()?;
        socket.connect(dest).ok()?;
        Some(socket.local_addr().ok()?.ip().to_string())
    };
    let v4 = probe("0.0.0.0:0", "1.1.1.1:443");
    let v6 = probe("[::]:0", "[2606:4700:4700::1111]:443");
    match (v4, v6) {
        (Some(v4), Some(v6)) => Some(format!("{v4}|{v6}")),
        (Some(ip), None) | (None, Some(ip)) => Some(ip),
        (None, None) => None,
    }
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
            file: file(source),
            link: None,
        }
    }

    /// Whether it came with a party, so it is someone else's and must not be kept.
    pub fn is_party_only(&self) -> bool {
        is_party_only(&self.addon)
    }

    /// What plays in `selection`, with the stream itself kept for the next resume. A link that
    /// `previous` already held keeps its age on the same route. `None` for a copy that came with a
    /// party: the link is someone else's.
    pub fn with_link(
        selection: &PlaybackSelection,
        previous: Option<&Self>,
        now_ms: i64,
        route: Option<String>,
    ) -> Option<Self> {
        let mut source = Self::of(selection)?;
        if source.is_party_only() {
            return None;
        }
        let selected = selection.selected()?;
        let stream = serde_json::to_value(&selected.stream).ok()?;
        let saved_ms = previous
            .and_then(|previous| previous.link.as_ref())
            .filter(|link| link.stream == stream && link.route == route)
            .map_or(now_ms, |link| link.saved_ms);
        source.link = Some(SavedLink {
            stream,
            name: selected.name.clone(),
            title: selected.title.clone(),
            description: selected.description.clone(),
            saved_ms,
            route,
        });
        Some(source)
    }

    /// The saved stream as a group of its own, while it is young enough to try and still on the
    /// same network route (for web links). It goes by its addon's key, so a link that has expired
    /// refreshes through that addon like any other.
    pub fn pinned(&self, now_ms: i64, route: Option<&str>) -> Option<StreamGroup> {
        // Links lent for a party were saved once, and may still be in the store.
        let link = self.link.as_ref().filter(|_| !self.is_party_only())?;
        if self.torrent.is_none() && link.route.as_deref() != route {
            return None;
        }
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
            embedded: false,
            state: StreamState::Ready(vec![StreamSource {
                stream: serde_json::from_value(link.stream.clone()).ok()?,
                name: link.name.clone(),
                title: link.title.clone(),
                description: link.description.clone(),
            }]),
        })
    }

    /// The same stream among `groups`, if its addon still offers it: by torrent, then by the
    /// file's name and size, then by label, as debrid links change on every lookup while these
    /// hold. Of several offers of one file, the one under the same label is the one that played.
    /// Prefers a live addon answer over [`SAVED_GROUP`] once one is present.
    pub fn find(&self, groups: &[StreamGroup]) -> Option<SourceRef> {
        // Another addon's sources can't change the order of this one's, so they go unread.
        let facts: Vec<_> = (groups.iter())
            .map(|group| match group.addon.as_str() == self.addon {
                true => read_group(group),
                false => GroupFacts::default(),
            })
            .collect();
        let offered: Vec<_> = (reliable(groups, &facts).into_iter())
            .filter_map(|at| {
                let source = source_at(groups, at)?;
                let saved = groups[at.group].name == SAVED_GROUP;
                Some((at, saved, Self::from_stream(&self.addon, source)))
            })
            .collect();
        let first = |live_only: bool, same: &dyn Fn(&Self) -> bool| {
            offered
                .iter()
                .find(|(_, saved, other)| (!live_only || !*saved) && same(other))
                .map(|(at, _, _)| *at)
        };
        let search = |live_only: bool| {
            let label = |other: &Self| other.label == self.label;
            let file = |other: &Self| self.file.is_some() && other.file == self.file;
            first(live_only, &|other| {
                self.torrent.is_some() && other.torrent == self.torrent
            })
            .or_else(|| first(live_only, &|other| file(other) && label(other)))
            .or_else(|| first(live_only, &file))
            .or_else(|| first(live_only, &label))
        };
        search(true).or_else(|| search(false))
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

fn file(source: &StreamSource) -> Option<(String, u64)> {
    let hints = &source.stream.behavior_hints;
    let size = hints.video_size.filter(|size| *size > 0)?;
    Some((hints.filename.clone()?, size))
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
/// a direct link that exceeds the recent budget and nobody set an order for its addon. A source
/// whose bitrate is neither printed nor known from its size and length is not demoted.
pub fn automatic(groups: &[StreamGroup], taste: &Taste) -> Option<SourceRef> {
    automatic_of(groups, &read(groups), taste)
}

fn automatic_of(groups: &[StreamGroup], facts: &[GroupFacts], taste: &Taste) -> Option<SourceRef> {
    let choices = recommended_of(groups, facts, taste);
    let sorted = |at: &SourceRef| {
        taste.sources.order_of(&groups[at.group]) != super::source_prefs::Order::Recommended
    };
    let budget = (taste.budget).filter(|_| !choices.first().is_some_and(sorted));
    match budget {
        Some(limit) => fitting(groups, facts, choices, limit, taste.seconds),
        None => choices.first().copied(),
    }
}

fn fitting(
    groups: &[StreamGroup],
    facts: &[GroupFacts],
    choices: Vec<SourceRef>,
    limit: f64,
    seconds: Option<f64>,
) -> Option<SourceRef> {
    let mut choices = choices.into_iter();
    let best = choices.next()?;
    let bitrate = |at: SourceRef| {
        let source = source_at(groups, at)?;
        let facts = facts_at(facts, at).filter(|facts| facts.direct)?;
        [&source.description, &source.title, &source.name]
            .into_iter()
            .flatten()
            .find_map(|label| label_mbps(label))
            .or_else(|| Some(mbps(facts.size_gb?.into(), seconds?)))
    };
    let waits = |at| facts_at(facts, at).is_none_or(|facts| facts.ready == Some(false));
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
    binge_sources(groups, group, taste).next()
}

fn of_binge_group(
    groups: &[StreamGroup],
    facts: &[GroupFacts],
    group: &str,
    taste: &Taste,
) -> Vec<SourceRef> {
    let mut order = kept(groups, facts, taste);
    order.retain(|at| source_at(groups, *at).is_some_and(|item| in_binge_group(item, group)));
    order
}

fn in_binge_group(source: &StreamSource, group: &str) -> bool {
    source.stream.behavior_hints.binge_group.as_deref() == Some(group)
}

/// Whether any source is in the binge group, playable or not. Asked before ranking, since an
/// episode waits for its release through many answers that lack it.
fn offers_binge_group(groups: &[StreamGroup], group: &str) -> bool {
    groups.iter().any(|item| match &item.state {
        StreamState::Ready(streams) => streams.iter().any(|item| in_binge_group(item, group)),
        _ => false,
    })
}

/// Every stream in an addon's binge group, best first. A copy the user has hidden as another
/// addon's duplicate still counts, or the release would seem gone.
pub fn binge_sources<'a>(
    groups: &'a [StreamGroup],
    group: &'a str,
    taste: &Taste,
) -> impl Iterator<Item = SourceRef> + 'a {
    let order = match offers_binge_group(groups, group) {
        true => of_binge_group(groups, &read(groups), group, taste),
        false => vec![],
    };
    order.into_iter()
}

/// Every playable stream, most reliable first: direct links the provider has ready, then
/// torrents by seeders and links still to be fetched, with
/// 1080p ahead of 4K unless the 4K stream is healthy, heavy files pushed down and dead
/// torrents last. Ties keep the account's addon order.
pub fn ranked(groups: &[StreamGroup]) -> Vec<SourceRef> {
    reliable(groups, &read(groups))
}

fn reliable(groups: &[StreamGroup], facts: &[GroupFacts]) -> Vec<SourceRef> {
    ordered(groups, facts, |_, facts| Some(score(facts, None, None)))
}

/// Whether [`ranked`] lists anything, without ranking it.
pub fn any_playable(groups: &[StreamGroup]) -> bool {
    groups.iter().any(playable)
}

/// Whether `group` has a source Panorama can play.
pub fn playable(group: &StreamGroup) -> bool {
    match &group.state {
        StreamState::Ready(streams) => {
            (streams.iter()).any(|source| super::source::resolve(source).is_ok())
        }
        _ => false,
    }
}

/// `new` with every group and stream `old` has kept in its old place, so a [`SourceRef`] into
/// `old` still names the same source. Lookups list addons in account order, so a late answer
/// lands in the middle, and fresh embedded metadata can reorder streams within a group.
pub fn keep_places(old: &[StreamGroup], new: Arc<Vec<StreamGroup>>) -> Arc<Vec<StreamGroup>> {
    let same = |a: &StreamGroup, b: &StreamGroup| {
        a.addon == b.addon && a.name == b.name && a.embedded == b.embedded
    };
    if new.len() >= old.len() && old.iter().zip(new.iter()).all(|(old, new)| old == new) {
        return new;
    }
    let mut rest: Vec<&StreamGroup> = new.iter().collect();
    let mut placed: Vec<StreamGroup> = old
        .iter()
        .map(|old| {
            let at = (rest.iter().position(|new| *new == old))
                .or_else(|| rest.iter().position(|new| same(old, new)));
            match at {
                Some(at) => merge_group(old, rest.remove(at)),
                None => old.clone(),
            }
        })
        .collect();
    placed.extend(rest.into_iter().cloned());
    Arc::new(placed)
}

fn merge_group(old: &StreamGroup, new: &StreamGroup) -> StreamGroup {
    match (&old.state, &new.state) {
        (StreamState::Ready(old_streams), StreamState::Ready(new_streams))
            if old_streams != new_streams =>
        {
            let mut merged = old_streams.clone();
            for stream in new_streams {
                if !merged.contains(stream) {
                    merged.push(stream.clone());
                }
            }
            StreamGroup {
                state: StreamState::Ready(merged),
                ..new.clone()
            }
        }
        // An addon that fails or comes up empty when asked again takes nothing back.
        (StreamState::Ready(_), StreamState::Failed(_) | StreamState::Empty) => old.clone(),
        _ => new.clone(),
    }
}

/// [`ranked`], moved by what this computer plays well. Reliability still comes first: no
/// preference lifts a dead torrent, or puts a torrent above a direct link that [`ranked`]
/// puts ahead of it (an oversized link can already sit below a torrent there). The user's own
/// order and filters, when they set any, come before all of it. An addon with an order of its
/// own keeps the places its sources earned among the others', and fills them in that order;
/// one whose colours come out wrong here never takes the place of one whose don't. When the user
/// hides duplicates, a file comes once.
pub fn recommended(groups: &[StreamGroup], taste: &Taste) -> Vec<SourceRef> {
    recommended_of(groups, &read(groups), taste)
}

fn recommended_of(groups: &[StreamGroup], facts: &[GroupFacts], taste: &Taste) -> Vec<SourceRef> {
    let order = kept(groups, facts, taste);
    if taste.sources.dedupe {
        distinct(groups, facts, order)
    } else {
        order
    }
}

/// The choices above, for a lookup already read.
impl Reading {
    pub fn recommended(&self, taste: &Taste) -> Vec<SourceRef> {
        recommended_of(&self.groups, &self.facts, taste)
    }

    pub fn automatic(&self, taste: &Taste) -> Option<SourceRef> {
        automatic_of(&self.groups, &self.facts, taste)
    }

    pub fn binge_source(&self, group: &str, taste: &Taste) -> Option<SourceRef> {
        let order = of_binge_group(&self.groups, &self.facts, group, taste);
        order.first().copied()
    }

    /// Whether [`ranked`] lists `at`.
    pub fn plays(&self, at: SourceRef) -> bool {
        facts_at(&self.facts, at).is_some()
    }
}

/// What tells a file from others, whichever addon lists it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum FileId {
    Torrent(String, Option<u32>),
    Named(String, u64),
}

/// Everything `source` says about which file it is. A name without a size, or a size without a
/// name, could be another file's.
fn file_ids(source: &StreamSource) -> impl Iterator<Item = FileId> {
    use panorama_core::addons::CoreSource;
    let torrent = match &source.stream.source {
        // Without an index the patterns choose the file, so the torrent alone doesn't name it.
        CoreSource::Torrent {
            info_hash,
            file_idx,
            file_must_include,
            ..
        } if file_idx.is_some() || file_must_include.is_empty() => {
            let hash = info_hash.iter().map(|byte| format!("{byte:02x}")).collect();
            Some(FileId::Torrent(hash, file_idx.map(u32::from)))
        }
        CoreSource::Url { url } if url.scheme() == "magnet" => {
            let magnet = panorama_core::torrent::TorrentSource::from_magnet(url.as_str()).ok();
            magnet.map(|magnet| FileId::Torrent(magnet.info_hash().to_lowercase(), None))
        }
        _ => None,
    };
    let named = file(source).and_then(|(name, size)| {
        let name = name.rsplit(['/', '\\']).next()?.to_lowercase();
        let words = name.split(|c: char| !c.is_alphanumeric());
        let name = words.filter(|word| !word.is_empty()).collect::<Vec<_>>();
        (!name.is_empty()).then(|| FileId::Named(name.join("."), size))
    });
    torrent.into_iter().chain(named)
}

fn source_at(groups: &[StreamGroup], at: SourceRef) -> Option<&StreamSource> {
    match &groups.get(at.group)?.state {
        StreamState::Ready(streams) => streams.get(at.stream),
        _ => None,
    }
}

fn facts_at(facts: &[GroupFacts], at: SourceRef) -> Option<&Facts> {
    facts.get(at.group)?.get(at.stream)?.as_ref()
}

/// How soon a copy can start: one the provider has, one that doesn't say, one still to be
/// fetched, then a torrent nobody seeds.
fn readiness(source: &StreamSource, facts: &Facts) -> u8 {
    match facts.ready {
        Some(true) => 3,
        Some(false) => 1,
        None if is_torrent(source) && facts.dead => 0,
        None => 2,
    }
}

/// The copies of one file: the one to list, and every identity any of them gives.
struct Copies {
    at: SourceRef,
    rank: (u8, bool),
    ids: Vec<FileId>,
}

/// `order` by file. A copy that shares identities with several groups shows they are one file, so
/// they join at the earliest of their places.
fn copies(groups: &[StreamGroup], facts: &[GroupFacts], order: Vec<SourceRef>) -> Vec<Copies> {
    let mut places: HashMap<FileId, usize> = HashMap::new();
    // A group that joined an earlier one leaves a gap, so the places of the rest hold.
    let mut copies: Vec<Option<Copies>> = vec![];
    for at in order {
        let (Some(source), Some(facts)) = (source_at(groups, at), facts_at(facts, at)) else {
            continue;
        };
        let ids: Vec<FileId> = file_ids(source).collect();
        let mut matched: Vec<usize> = ids
            .iter()
            .filter_map(|id| places.get(id).copied())
            .collect();
        matched.sort_unstable();
        matched.dedup();
        let rank = (
            readiness(source, facts),
            groups[at.group].name != SAVED_GROUP,
        );
        let place = matched.first().copied().unwrap_or(copies.len());
        let mut file = match copies.get_mut(place).and_then(Option::take) {
            Some(file) => file,
            None => {
                copies.push(None);
                Copies {
                    at,
                    rank,
                    ids: vec![],
                }
            }
        };
        for &other in matched.iter().skip(1) {
            let Some(other) = copies[other].take() else {
                continue;
            };
            if file.rank < other.rank {
                (file.at, file.rank) = (other.at, other.rank);
            }
            for id in other.ids {
                places.insert(id.clone(), place);
                file.ids.push(id);
            }
        }
        if file.rank < rank {
            (file.at, file.rank) = (at, rank);
        }
        for id in ids {
            if places.insert(id.clone(), place).is_none() {
                file.ids.push(id);
            }
        }
        copies[place] = Some(file);
    }
    copies.into_iter().flatten().collect()
}

/// `order` with each file once, at its first copy's place: that copy, unless a later one can
/// start sooner. Only the order loses entries, so every [`SourceRef`] still names its source.
fn distinct(groups: &[StreamGroup], facts: &[GroupFacts], order: Vec<SourceRef>) -> Vec<SourceRef> {
    let copies = copies(groups, facts, order);
    copies.into_iter().map(|file| file.at).collect()
}

/// Puts `chosen` in the place of its duplicate in `shown`, so a list says which copy plays.
pub fn show_chosen_copy(groups: &[StreamGroup], shown: &mut [SourceRef], chosen: SourceRef) {
    let Some(source) = source_at(groups, chosen).filter(|_| !shown.contains(&chosen)) else {
        return;
    };
    let ids: Vec<FileId> = file_ids(source).collect();
    // The listed copy may share nothing with `chosen` but through a third.
    let facts = read(groups);
    let Some(file) = copies(groups, &facts, reliable(groups, &facts))
        .into_iter()
        .find(|file| file.ids.iter().any(|id| ids.contains(id)))
    else {
        return;
    };
    let copy = shown.iter_mut().find(|at| {
        source_at(groups, **at)
            .is_some_and(|other| file_ids(other).any(|id| file.ids.contains(&id)))
    });
    if let Some(copy) = copy {
        *copy = chosen;
    }
}

/// Points for a source in the language the user listens in: more than one step of resolution,
/// and less than being ready to start.
const SPOKEN: i32 = 250;

/// [`recommended`], with every copy of a file.
fn kept(groups: &[StreamGroup], facts: &[GroupFacts], taste: &Taste) -> Vec<SourceRef> {
    let prefs = &taste.sources;
    let language = prefs.spoken();
    let points = |source: &StreamSource, facts: &Facts| {
        // Wrong colours cost more than the right language is worth.
        let spoken = !off_colour(facts.video, taste)
            && language.is_some_and(|language| facts.spoken_in(language, source));
        let points = score(facts, taste.seconds, taste.budget)
            + preference(facts.video, taste)
            + if spoken { SPOKEN } else { 0 };
        (points, finish(facts.video, taste))
    };
    let off = |facts: &Facts| off_colour(facts.video, taste);
    let mut order = ordered(groups, facts, |source, facts| {
        prefs
            .allows(source, facts)
            .then(|| prefs.rank(facts, off(facts), points(source, facts)))
    });
    for (index, group) in groups.iter().enumerate() {
        let Some(own) = prefs.own_order(group) else {
            continue;
        };
        let read = &facts[index];
        for wrong in [false, true] {
            let kept = ordered(
                slice::from_ref(group),
                slice::from_ref(read),
                |source, facts| {
                    (prefs.allows(source, facts) && off(facts) == wrong)
                        .then(|| own_rank(own, facts, wrong, points(source, facts)))
                },
            );
            let places = order
                .iter_mut()
                .filter(|at| at.group == index && read[at.stream].as_ref().map(off) == Some(wrong));
            for (place, at) in places.zip(kept) {
                place.stream = at.stream;
            }
        }
    }
    order
}

/// Whether the renderer in use would show the picture purple and green.
fn off_colour(video: Traits, taste: &Taste) -> bool {
    taste.legacy_renderer && video.dv_only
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
        if video.hdr() == Some(true) && taste.hdr != Some(true) {
            points -= 150;
        }
    }
    if taste.profile == Profile::High
        && video.is_4k()
        && video.hdr() == Some(true)
        && decodes == Some(true)
        && taste.hdr == Some(true)
    {
        points += 60;
    }
    if taste.strained.iter().any(|slow| video.as_heavy_as(slow)) {
        points -= 300;
    }
    // Purple and green is worse than any lower resolution.
    if off_colour(video, taste) {
        points -= 500;
    }
    points.max(-500)
}

/// Settles a tie between sources as reliable and heavy as each other: the better picture, when
/// this screen can show it, then Dolby Atmos.
fn finish(video: Traits, taste: &Taste) -> i32 {
    // HDR is the harder file to decode, so not where that is in doubt.
    let decodes = (video.codec)
        .is_none_or(|codec| taste.decoders.decodes(codec, video.ten_bit) == Some(true));
    let range = match video.range.filter(|_| decodes && taste.hdr == Some(true)) {
        Some(DynamicRange::DolbyVision) => 3,
        Some(DynamicRange::Hdr10Plus) => 2,
        Some(DynamicRange::Hdr) => 1,
        Some(DynamicRange::Sdr) | None => 0,
    };
    range * 2 + i32::from(video.atmos)
}

/// Every playable source `rank` keeps, highest first.
fn ordered<R: Ord>(
    groups: &[StreamGroup],
    facts: &[GroupFacts],
    rank: impl Fn(&StreamSource, &Facts) -> Option<R>,
) -> Vec<SourceRef> {
    let rank = &rank;
    let mut scored = groups
        .iter()
        .zip(facts)
        .enumerate()
        .filter_map(|(group, (item, facts))| match &item.state {
            StreamState::Ready(streams) => Some((group, streams.iter().zip(facts.iter()))),
            _ => None,
        })
        .flat_map(|(group, sources)| {
            (sources.enumerate()).filter_map(move |(stream, (source, facts))| {
                let rank = rank(source, facts.as_ref()?)?;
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
fn score(facts: &Facts, seconds: Option<f64>, budget: Option<f64>) -> i32 {
    let (direct, seeders) = (facts.direct, facts.seeders);
    let rate = (facts.size_gb).map(|gb| mbps(gb.into(), seconds.unwrap_or(7200.0)));
    let fits = direct
        && rate
            .zip(budget)
            .is_some_and(|(rate, budget)| rate <= budget.min(HEAVIEST_MBPS));
    let transport = match (direct, seeders) {
        (true, _) if facts.ready == Some(false) => 0,
        (true, _) => 1000,
        (false, Some(0)) => -10_000,
        (false, Some(seeders)) => seeders.min(200) as i32 * 2,
        (false, None) => 60,
    };
    let healthy = direct || seeders.is_some_and(|seeders| seeders >= 100);
    let resolution = match facts.video.height {
        Some(2160..) if healthy && (fits || rate.is_none_or(|rate| rate <= HEAVY_4K_MBPS)) => 350,
        Some(2160..) => 120,
        Some(1080..) => 300,
        Some(720..) => 200,
        Some(_) => 50,
        None => 150,
    };
    let weight = match rate {
        _ if fits => 0,
        Some(rate) if rate > HEAVIEST_MBPS => -300,
        Some(rate) if rate > HEAVY_MBPS => -150,
        _ => 0,
    };
    transport + resolution + weight
}

/// Marks for a file the provider still has to fetch. They are looked for before [`HELD`]: some
/// contain one, as "uncached" does.
const TO_FETCH: [&str; 6] = ["⏳", "❌", "🎟", "NOT READY", "UNCACHED", " DOWNLOAD]"];
/// Marks for a file the provider has. "Ready" and "instant" only count with their sign, since
/// films are called both.
const HELD: [&str; 5] = ["⚡", "🎫", "CACHED", "(INSTANT", "+]"];

/// Whether the provider already has the file, from the mark addons print beside its name
/// ("[TB⚡]", "[RD+]" against "[TB⏳]", "[RD download]"); `None` without one, and for a torrent,
/// which has no provider. A description may use the same symbols for a running time or a speed,
/// so there only the whole phrase counts, which AIOStreams' prism format prints on its own line.
pub fn ready(source: &StreamSource) -> Option<bool> {
    if is_torrent(source) {
        return None;
    }
    let marked = |text: &str, marks: &[&str]| marks.iter().any(|mark| text.contains(mark));
    let name = source.name.as_deref().unwrap_or_default().to_uppercase();
    if marked(&name, &TO_FETCH) {
        return Some(false);
    }
    if marked(&name, &HELD) {
        return Some(true);
    }
    let text = (source.description.as_deref())
        .or(source.title.as_deref())?
        .to_uppercase();
    // Prism calls a plain web link "not ready" too, though there is no provider to fetch it.
    if marked(&text, &["❌ NOT READY", "❌NOT READY"]) {
        (!text.contains("WEB LINK")).then_some(false)
    } else {
        marked(&text, &["⚡READY", "⚡ READY"]).then_some(true)
    }
}

/// Whether the labels count no seeders at all.
pub(super) fn dead(source: &StreamSource) -> bool {
    [&source.name, &source.title, &source.description]
        .into_iter()
        .flatten()
        .any(|label| super::torrent_ui::parse_seeders(label) == Some(0))
}

#[cfg(test)]
#[path = "selection_property_tests.rs"]
mod property_tests;

#[cfg(test)]
#[path = "selection_reading_tests.rs"]
mod reading_tests;

#[cfg(test)]
mod ranking {
    use super::*;
    use crate::performance::Decoders;
    use panorama_core::addons::AddonKey;

    fn within_budget(
        groups: &[StreamGroup],
        choices: Vec<SourceRef>,
        limit: f64,
        seconds: Option<f64>,
    ) -> Option<SourceRef> {
        fitting(groups, &read(groups), choices, limit, seconds)
    }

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
                embedded: false,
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
    fn a_better_picture_and_sound_only_settle_ties() {
        let on = |hdr| Taste {
            hdr: Some(hdr),
            ..Default::default()
        };
        let labels = [
            "Film 2160p",
            "Film 2160p Atmos",
            "Film 2160p HDR",
            "Film 2160p HDR10+",
            "Film 2160p DV HDR10",
            "Film 2160p DV HDR10 Atmos",
        ];
        for last in 1..labels.len() {
            assert_eq!(best(&labels[..=last], &on(true)), labels[last]);
        }
        // A screen without HDR gains nothing from it, but sound still counts.
        assert_eq!(best(&labels, &on(false)), labels[1]);
        // A heavier file or a lower resolution is never worth it.
        let heavy = ["Film 2160p 9 GB", "Film 2160p DV Atmos 70 GB"];
        assert_eq!(best(&heavy, &on(true)), heavy[0]);
        let small = ["Film 2160p", "Film 1080p DV Atmos"];
        assert_eq!(best(&small, &on(true)), small[0]);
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

    #[test]
    fn dolby_vision_alone_gives_way_while_the_older_renderer_draws() {
        let labels = ["Film 2160p DV HEVC", "Film 1080p HEVC", "Film 720p"];
        let taste = |legacy_renderer| Taste {
            legacy_renderer,
            decoders: ALL,
            ..Default::default()
        };
        assert_eq!(best(&labels, &taste(false)), labels[0]);
        assert_eq!(best(&labels, &taste(true)), labels[1]);
        assert_eq!(best(&labels[..1], &taste(true)), labels[0]);
        let hybrid = ["Film 2160p DV HDR10 HEVC", "Film 1080p HEVC"];
        assert_eq!(best(&hybrid, &taste(true)), hybrid[0]);

        // Even in the order the addon lists them, whether chosen for every addon or for this one.
        let one = groups(vec![
            labels
                .iter()
                .map(|label| source(serde_json::json!({"url": "https://x.invalid/a"}), label))
                .collect(),
        ]);
        use crate::playback::source_prefs::{Order, SourcePrefs};
        let everyone = SourcePrefs {
            order: Order::Addon,
            ..Default::default()
        };
        let mut this_one = SourcePrefs::default();
        this_one.set_order(&one[0], Order::Addon);
        for sources in [everyone, this_one] {
            let listed = |legacy_renderer| -> Vec<usize> {
                let taste = Taste {
                    sources: sources.clone(),
                    ..taste(legacy_renderer)
                };
                let order = recommended(&one, &taste);
                order.iter().map(|at| at.stream).collect()
            };
            assert_eq!(listed(false), [0, 1, 2]);
            assert_eq!(listed(true), [1, 2, 0]);
        }
    }

    /// `name` is the file's, given with its size in bytes.
    fn file(label: &str, name: &str, size: u64) -> StreamSource {
        let hints = serde_json::json!({"filename": name, "videoSize": size});
        source(
            serde_json::json!({"url": "https://x.invalid/a", "behaviorHints": hints}),
            label,
        )
    }

    fn at_file(hash: char, index: Option<u32>, label: &str) -> StreamSource {
        let hash = hash.to_string().repeat(40);
        let mut stream = serde_json::json!({ "infoHash": hash });
        if let Some(index) = index {
            stream["fileIdx"] = index.into();
        }
        source(stream, label)
    }

    fn once() -> Taste {
        let sources = crate::playback::source_prefs::SourcePrefs {
            dedupe: true,
            ..Default::default()
        };
        Taste {
            sources,
            ..Default::default()
        }
    }

    #[test]
    fn a_torrent_two_addons_list_comes_once() {
        let sources = groups(vec![
            vec![
                at_file('a', Some(1), "1080p 👤 20"),
                at_file('a', Some(2), "1080p 👤 19"),
            ],
            vec![
                at_file('a', Some(1), "1080p 👤 90"),
                at_file('b', Some(1), "1080p 👤 10"),
                at_file('a', None, "1080p 👤 5"),
            ],
        ]);
        // The better-ranked copy stays; another file or another torrent is no copy.
        assert_eq!(
            recommended(&sources, &once()),
            [at(1, 0), at(0, 1), at(1, 1), at(1, 2)]
        );
        assert_eq!(recommended(&sources, &Taste::default()).len(), 5);
    }

    #[test]
    fn a_file_is_known_by_its_name_and_size_together() {
        let sources = groups(vec![
            vec![file("1080p", "Film.2022.1080p.mkv", 900)],
            vec![
                file("1080p", "pack/film 2022 1080p.MKV", 900),
                file("1080p", "Film.2022.1080p.mkv", 901),
                file("1080p", "Film.2022.1080p.mkv", 0),
                file("1080p", "Film.2022.1080p.mkv", 0),
                file("1080p", "", 900),
                file("1080p", "", 900),
                link("1080p"),
                link("1080p"),
            ],
        ]);
        let kept = recommended(&sources, &once());
        assert_eq!(kept.len(), 8);
        assert!(kept.contains(&at(0, 0)) && !kept.contains(&at(1, 0)));
    }

    #[test]
    fn the_copy_that_can_start_takes_its_duplicates_place() {
        use crate::playback::source_prefs::Order;
        let copy = |mark: &str, name: &str, size| StreamSource {
            name: Some(mark.into()),
            ..file("1080p", name, size)
        };
        let sources = groups(vec![
            vec![
                copy("[RD download]", "Film.mkv", 900),
                copy("[RD+]", "Other.mkv", 800),
            ],
            vec![copy("[TB⚡]", "Film.mkv", 900)],
        ]);
        let mut taste = once();
        for order in Order::ALL {
            taste.sources.order = order;
            let kept = recommended(&sources, &taste);
            assert_eq!(kept.len(), 2, "{order:?}");
            assert!(kept.contains(&at(1, 0)), "{order:?}");
        }
        // In the addons' own order it moves up to where the file was first listed.
        taste.sources.order = Order::Addon;
        assert_eq!(recommended(&sources, &taste), [at(1, 0), at(0, 1)]);
        assert_eq!(automatic(&sources, &taste), Some(at(1, 0)));
    }

    #[test]
    fn hiding_duplicates_never_moves_or_loses_a_source() {
        let copy = |addon: &str| {
            let mut copy = file("[TB⚡] 1080p", "Film.mkv", 900);
            copy.stream.behavior_hints.binge_group = Some(addon.into());
            copy
        };
        let first = groups(vec![vec![copy("one")], vec![copy("two")]]);
        let taste = once();
        assert_eq!(recommended(&first, &taste), [at(0, 0)]);
        // A hidden copy is still what a resume, or the next episode of its release, finds.
        let hidden = playing(first.clone(), at(1, 0));
        assert_eq!(hidden.find(&first), Some(at(1, 0)));
        assert_eq!(binge_source(&first, "two", &taste), Some(at(1, 0)));
        let mut shown = recommended(&first, &taste);
        show_chosen_copy(&first, &mut shown, at(1, 0));
        assert_eq!(shown, [at(1, 0)]);
        // A late addon changes neither the list nor what the refs into it name.
        let mut late = groups(vec![
            vec![copy("three")],
            vec![copy("one")],
            vec![copy("two")],
        ]);
        late.rotate_left(1);
        for (index, group) in late.iter_mut().enumerate().take(2) {
            group.addon = first[index].addon.clone();
            group.name = first[index].name.clone();
        }
        late[2].addon = serde_json::from_value("late".into()).unwrap();
        late.rotate_right(1);
        let placed = keep_places(&first, Arc::new(late));
        assert_eq!(placed[..2], first[..]);
        assert_eq!(recommended(&placed, &taste), [at(0, 0)]);
    }

    /// A torrent that names its file and size as well as its hash.
    fn named_torrent(hash: char, label: &str, name: &str, size: u64) -> StreamSource {
        let hints = serde_json::json!({"filename": name, "videoSize": size});
        let hash = hash.to_string().repeat(40);
        source(
            serde_json::json!({"infoHash": hash, "fileIdx": 1, "behaviorHints": hints}),
            label,
        )
    }

    #[test]
    fn a_copy_that_links_two_listed_files_makes_them_one() {
        let sources = groups(vec![vec![
            at_file('a', Some(1), "1080p 👤 90"),
            file("1080p", "Film.mkv", 900),
            named_torrent('a', "1080p 👤 5", "Film.mkv", 900),
            file("1080p", "Other.mkv", 900),
        ]]);
        let kept = recommended(&sources, &once());
        assert_eq!(kept.len(), 2);
        assert!(kept.contains(&at(0, 3)));
    }

    #[test]
    fn a_chosen_copy_is_placed_through_an_identity_only_a_third_copy_shares() {
        let fetch = StreamSource {
            name: Some("[RD download]".into()),
            ..file("1080p", "Film.mkv", 900)
        };
        let sources = groups(vec![vec![
            named_torrent('a', "1080p 👤 0", "Film.mkv", 900),
            at_file('a', Some(1), "1080p 👤 90"),
            fetch,
        ]]);
        let mut shown = recommended(&sources, &once());
        assert_eq!(shown, [at(0, 1)]);
        show_chosen_copy(&sources, &mut shown, at(0, 2));
        assert_eq!(shown, [at(0, 2)]);
    }

    #[test]
    fn a_language_never_lifts_wrong_colours_over_right_ones() {
        let mut taste = Taste {
            legacy_renderer: true,
            ..Default::default()
        };
        taste.sources.language = Some("fr".into());
        let labels = ["Film 2160p DV FRENCH", "Film 720p SDR\n💾 60 GB"];
        assert_eq!(best(&labels, &taste), labels[1]);
        // Among colours that come out right, the language still counts.
        let compatible = ["Film 1080p SDR", "Film 720p SDR FRENCH"];
        assert_eq!(best(&compatible, &taste), compatible[1]);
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
    fn a_late_addon_does_not_move_the_source_that_plays() {
        let stream = |name: &str| source(serde_json::json!({"url": "https://x.invalid/a"}), name);
        let mut all = groups(vec![
            vec![stream("a")],
            vec![stream("b")],
            vec![stream("c")],
        ]);
        for (index, group) in all.iter_mut().enumerate() {
            group.addon = serde_json::from_value(format!("addon#{index}").into()).unwrap();
        }
        let names = |groups: &[StreamGroup]| -> Vec<String> {
            groups
                .iter()
                .map(|group| group.addon.as_str().into())
                .collect()
        };
        // The second addon answered first and plays; the others land around it.
        let old = [all[1].clone()];
        let placed = keep_places(&old, Arc::new(all.clone()));
        assert_eq!(placed[0], all[1]);
        assert_eq!(names(&placed), ["addon#1", "addon#0", "addon#2"]);
        // One that has yet to answer a new lookup stays, and so does one that answers it with
        // nothing: the source playing may be its.
        let mut newer = all[2].clone();
        newer.state = StreamState::Empty;
        let placed = keep_places(&placed, Arc::new(vec![newer.clone()]));
        assert_eq!(names(&placed), ["addon#1", "addon#0", "addon#2"]);
        assert_eq!((&placed[0], &placed[2]), (&all[1], &all[2]));
        // Nothing moved, nothing is copied.
        let more = Arc::new(all.clone());
        assert!(Arc::ptr_eq(&keep_places(&all[..2], more.clone()), &more));
    }

    #[test]
    fn an_addons_embedded_group_does_not_take_the_place_of_the_one_that_plays() {
        let link = |file: &str| {
            let url = format!("https://x.invalid/{file}");
            source(serde_json::json!({ "url": url }), file)
        };
        let playing = groups(vec![vec![link("v1")]]).remove(0);
        let embedded = StreamGroup {
            embedded: true,
            state: StreamState::Ready(vec![link("embedded")]),
            ..playing.clone()
        };
        // The same answer again, then one the addon has since changed.
        let newer = StreamGroup {
            state: StreamState::Ready(vec![link("v2")]),
            ..playing.clone()
        };
        let placed = keep_places(
            std::slice::from_ref(&playing),
            Arc::new(vec![embedded.clone(), playing.clone()]),
        );
        assert_eq!(*placed, [playing.clone(), embedded.clone()]);

        let placed = keep_places(
            std::slice::from_ref(&playing),
            Arc::new(vec![embedded.clone(), newer]),
        );
        let merged = StreamGroup {
            state: StreamState::Ready(vec![link("v1"), link("v2")]),
            ..playing
        };
        assert_eq!(*placed, [merged, embedded]);
    }

    #[test]
    fn a_saved_link_is_tried_first_only_while_young_on_same_route_and_never_printed() {
        let hour = 60 * 60 * 1000;
        let selection = debrid_selection("https://rd.test/token-1/a.mkv");
        let saved =
            LastSource::with_link(&selection, None, 10 * hour, Some("192.168.1.5".into())).unwrap();
        assert!(!format!("{saved:?}").contains("token-1"));
        let group = saved
            .pinned(12 * hour, Some("192.168.1.5"))
            .expect("two hours old on the same route");
        assert_eq!(group.name, SAVED_GROUP);
        assert_eq!(group.addon, selection.groups[0].addon);
        let StreamState::Ready(streams) = &group.state else {
            panic!("ready");
        };
        assert_eq!(streams[0], *selection.selected().unwrap());
        assert!(
            saved.pinned(12 * hour, Some("172.16.0.2")).is_none(),
            "route changed (e.g. Cloudflare WARP toggled)"
        );
        assert!(
            saved.pinned(13 * hour + 1, Some("192.168.1.5")).is_none(),
            "three hours is the limit"
        );
        assert!(
            saved.pinned(9 * hour, Some("192.168.1.5")).is_none(),
            "a clock set back"
        );
    }

    #[test]
    fn a_saved_link_without_a_route_is_rejected_once_a_route_is_known() {
        let selection = debrid_selection("https://rd.test/token-1/a.mkv");
        let legacy = LastSource::with_link(&selection, None, 1000, None).unwrap();
        assert!(legacy.pinned(2000, Some("172.16.0.2")).is_none());
    }

    #[test]
    fn a_saved_torrent_stays_pinned_across_route_changes() {
        let mut selection = debrid_selection("https://rd.test/ignored");
        selection.groups = Arc::new(groups(vec![vec![torrent('a', "Film 1080p\n👤 50")]]));
        let saved =
            LastSource::with_link(&selection, None, 1000, Some("192.168.1.5".into())).unwrap();
        assert!(saved.pinned(2000, Some("172.16.0.2")).is_some());
    }

    #[test]
    fn playing_a_saved_link_again_does_not_renew_it() {
        let hour = 60 * 60 * 1000;
        let route = Some("192.168.1.5".to_owned());
        let selection = debrid_selection("https://rd.test/token-1/a.mkv");
        let first = LastSource::with_link(&selection, None, 0, route.clone()).unwrap();
        let again =
            LastSource::with_link(&selection, Some(&first), 2 * hour, route.clone()).unwrap();
        assert!(again.pinned(3 * hour + 1, route.as_deref()).is_none());
        // A fresh link from the addon starts its own life.
        let fresh = debrid_selection("https://rd.test/token-2/a.mkv");
        let renewed = LastSource::with_link(&fresh, Some(&first), 2 * hour, route.clone()).unwrap();
        assert!(renewed.pinned(3 * hour + 1, route.as_deref()).is_some());
    }

    #[test]
    fn live_addon_match_beats_saved_group_and_falls_back_when_absent() {
        let route = Some("192.168.1.5".to_owned());
        let old = debrid_selection("https://elf.test/old-ip/a.mkv");
        let saved = LastSource::with_link(&old, None, 1000, route.clone()).unwrap();
        let pinned = saved.pinned(2000, route.as_deref()).unwrap();
        let fresh = debrid_selection("https://elf.test/new-ip/a.mkv").groups[0].clone();
        // Before any addon answers, the saved link is picked.
        assert_eq!(saved.find(std::slice::from_ref(&pinned)), Some(at(0, 0)));
        // Once the live addon answers with the same source, its fresh URL wins over SavedLink.
        let combined = vec![pinned.clone(), fresh];
        assert_eq!(saved.find(&combined), Some(at(1, 0)));
        // Deduplication also keeps the live addon's fresh copy over the saved copy.
        let mut with_hint = combined;
        for group in &mut with_hint {
            if let StreamState::Ready(streams) = &mut group.state {
                streams[0].stream.behavior_hints.filename = Some("Film.1080p.mkv".into());
                streams[0].stream.behavior_hints.video_size = Some(4_000_000_000);
            }
        }
        let mut deduped = Taste::default();
        deduped.sources.dedupe = true;
        assert_eq!(recommended(&with_hint, &deduped), vec![at(1, 0)]);
    }

    #[test]
    fn sources_saved_before_links_still_load() {
        let old = br#"{"addon":"a","torrent":null,"label":"Film","binge_group":null}"#;
        let last: LastSource = serde_json::from_slice(old).unwrap();
        assert!(last.pinned(0, None).is_none());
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
        use crate::playback::launch::{BINGE_WAIT, LAST_SOURCE_WAIT, Pick};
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
        // The next episode doesn't wait for good either, when its release is nowhere to be seen.
        let binge = Pick::Binge("addon|1080p|WEB".into());
        assert_eq!(binge.early(&after, None, &taste), None);
        assert_eq!(binge.after_wait(&after, None, &taste), Some(at(0, 0)));
        assert_eq!(Pick::Ranked.holds_out(), Some(LAST_SOURCE_WAIT));
        assert_eq!(binge.holds_out(), Some(BINGE_WAIT));
    }

    #[test]
    fn a_late_addon_or_a_failed_second_answer_moves_no_source() {
        let named = |addon: &str, state: StreamState| StreamGroup {
            addon: serde_json::from_value(addon.into()).unwrap(),
            name: addon.into(),
            embedded: false,
            state,
        };
        let ready = |url: &str| {
            let stream = serde_json::json!({ "url": url });
            StreamState::Ready(vec![source(stream, "Film 1080p")])
        };
        let [first, last] = ["https://a.test/1.mkv", "https://c.test/1.mkv"];
        let early = vec![named("a", ready(first)), named("c", ready(last))];
        let tried = [at(0, 0), at(1, 0)];
        let streams = |groups: &[StreamGroup]| {
            tried.map(|source| match &groups[source.group].state {
                StreamState::Ready(streams) => streams[source.stream].clone(),
                _ => panic!("a source"),
            })
        };
        // `b` stands between them in the account and answers last.
        let late = vec![
            named("a", ready(first)),
            named("b", ready("https://b.test/1.mkv")),
            named("c", ready(last)),
        ];
        let heard = keep_places(&early, Arc::new(late));
        assert_eq!(streams(&heard), streams(&early));
        assert_eq!(heard.len(), 3);
        let failed = vec![
            named(
                "a",
                StreamState::Failed(panorama_core::addons::FailureKind::Timeout),
            ),
            named("c", ready(last)),
        ];
        let again = keep_places(&heard, Arc::new(failed));
        assert_eq!(streams(&again), streams(&early));
        // The player and the host place the same answer alike, one after the other.
        assert_eq!(keep_places(&heard, again.clone()), again);
    }

    /// The names and descriptions AIOStreams' own formatters print.
    #[test]
    fn every_aiostreams_format_says_whether_it_is_ready() {
        for (name, description, expected) in [
            ("[RD+] Torrentio 1080p", "", Some(true)),
            ("[RD download] Torrentio 1080p", "", Some(false)),
            ("Comet (Instant TB) (1080p)", "", Some(true)),
            ("Comet (TB) (1080p)", "", None),
            ("[TB⚡] Comet 2160p", "", Some(true)),
            ("[TB⏳] Comet 2160p", "", Some(false)),
            ("✨ 4K 🎫 \nWEB-DL", "", Some(true)),
            ("✨ 4K 🎟️ \nWEB-DL", "", Some(false)),
            ("🚀 FHD", "🎬 Film\n⚡Ready (TB) 🔍Comet", Some(true)),
            ("🚀 FHD", "🎬 Film\n❌ Not Ready (TB) 🔍Comet", Some(false)),
            ("🚀 FHD", "🎬 Film\n❌ Not Ready 💻 Web Link 🔍Site", None),
            ("[RD] Uncached 1080p", "", Some(false)),
            ("⚡ Not Ready 1080p", "", Some(false)),
            // Film names, running times and speeds are not marks.
            ("Addon 1080p", "Ready Player One ⚡ 90 Mbps ⏳ 2h 20m", None),
            ("Addon Instant Family 1080p", "", None),
        ] {
            let source = StreamSource {
                name: Some(name.into()),
                title: Some(description.into()),
                description: Some(description.into()),
                ..link("")
            };
            assert_eq!(ready(&source), expected, "{name} / {description}");
        }
        let mut peer = torrent('a', "Film");
        peer.name = Some("[P2P] ⏳] AIOStreams 1080p".into());
        assert_eq!(ready(&peer), None);
    }

    #[test]
    fn a_torrent_nobody_seeds_is_dead_under_any_sign() {
        for sign in ["👤 ", "👥 ", "🌱 ", "⇄ ", "Seeders: "] {
            assert!(dead(&torrent('a', &format!("Film 1080p\n{sign}0"))));
            assert!(!dead(&torrent('a', &format!("Film 1080p\n{sign}10"))));
        }
    }

    #[test]
    fn a_file_is_found_by_its_name_and_size_before_its_label() {
        let file = |url: &str, name: &str, size: u64, label: &str| {
            let hints = serde_json::json!({ "filename": name, "videoSize": size });
            source(
                serde_json::json!({ "url": url, "behaviorHints": hints }),
                label,
            )
        };
        let last = playing(
            groups(vec![vec![file("https://a.test/1", "Film.mkv", 9, "👥 12")]]),
            at(0, 0),
        );
        let after = groups(vec![vec![
            file("https://a.test/2", "Extended.mkv", 9, "👥 12"),
            file("https://a.test/3", "Film.mkv", 8, "👥 12"),
            file("https://a.test/4", "Film.mkv", 9, "👥 13"),
        ]]);
        assert_eq!(last.find(&after), Some(at(0, 2)));
        // The same file from two providers: the one that played.
        let twice = groups(vec![vec![
            file("https://a.test/5", "Film.mkv", 9, "👥 14"),
            file("https://a.test/6", "Film.mkv", 9, "👥 12"),
        ]]);
        assert_eq!(last.find(&twice), Some(at(0, 1)));
        // An addon that stops naming its files is still matched by label.
        let plain = groups(vec![vec![link("Else"), link("👥 12")]]);
        assert_eq!(last.find(&plain), Some(at(0, 1)));
    }

    #[test]
    fn keep_places_preserves_stream_indices_when_a_group_reorders() {
        let a = link("Stream A");
        let b = link("Stream B");
        let c = link("Stream C");
        let old = groups(vec![vec![a.clone(), b.clone()]]);
        let new = Arc::new(groups(vec![vec![b.clone(), c.clone(), a.clone()]]));
        let merged = keep_places(&old, new);
        let StreamState::Ready(streams) = &merged[0].state else {
            panic!("expected ready group");
        };
        assert_eq!(streams, &[a, b, c]);
    }
}
