//! How the user wants sources picked: which to play first, and which to leave out.
use super::{
    selection::ready,
    traits::{DynamicRange, Language, Traits},
};
use panorama_core::addons::{StreamGroup, StreamSource};
use serde::{Deserialize, Serialize};
use std::{cmp::Reverse, collections::BTreeMap};

/// Which playable source comes first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    /// What starts most reliably and suits this computer.
    #[default]
    Recommended,
    FullHd,
    UltraHd,
    Smallest,
    /// As the addons list them, for someone who sorts them there.
    Addon,
}

impl Order {
    pub const ALL: [Self; 5] = [
        Self::Recommended,
        Self::FullHd,
        Self::UltraHd,
        Self::Smallest,
        Self::Addon,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Recommended => "Recommended",
            Self::FullHd => "1080p first",
            Self::UltraHd => "4K first",
            Self::Smallest => "Smallest first",
            Self::Addon => "Addon order",
        }
    }
}

/// Which pictures to leave out, by the range their labels name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HdrFilter {
    #[default]
    Any,
    SdrOnly,
    NoDolbyVision,
}

impl HdrFilter {
    pub const ALL: [Self; 3] = [Self::Any, Self::SdrOnly, Self::NoDolbyVision];

    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "Any",
            Self::SdrOnly => "SDR only",
            Self::NoDolbyVision => "No Dolby Vision",
        }
    }

    /// Whether it lets `source` through; one that doesn't name its range always is.
    fn keeps(self, source: &StreamSource) -> bool {
        match self {
            Self::Any => true,
            Self::SdrOnly => Traits::of(source).hdr() != Some(true),
            Self::NoDolbyVision => Traits::of(source).range != Some(DynamicRange::DolbyVision),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourcePrefs {
    pub order: Order,
    /// The order chosen for one addon's sources, by its manifest id: that outlasts a new
    /// configuration, which changes the addon's address and so its key.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub addons: BTreeMap<String, Order>,
    /// The largest file to play, in GB; zero is any size.
    pub max_gb: u32,
    pub hide_unready: bool,
    pub hide_torrents: bool,
    /// List a file once, however many addons offer it.
    pub dedupe: bool,
    pub hdr: HdrFilter,
    /// The code of the [`Language`] whose sources go first; none is any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

/// An addon's manifest id, which its key starts with.
pub fn manifest_id(group: &StreamGroup) -> &str {
    let key = group.addon.as_str();
    key.split_once('#').map_or(key, |(id, _)| id)
}

/// AIOStreams merges and sorts other addons by rules its user wrote.
fn sorts_its_own(group: &StreamGroup) -> bool {
    [manifest_id(group), &group.name]
        .iter()
        .any(|name| name.to_lowercase().contains("aiostreams"))
}

impl SourcePrefs {
    /// The order `group` keeps for its own sources, when it isn't everyone's: the one chosen
    /// for it, else AIOStreams' own.
    pub fn own_order(&self, group: &StreamGroup) -> Option<Order> {
        (self.addons.get(manifest_id(group)).copied())
            .or_else(|| sorts_its_own(group).then_some(Order::Addon))
    }

    /// The order `group`'s sources are in.
    pub fn order_of(&self, group: &StreamGroup) -> Order {
        self.own_order(group).unwrap_or(self.order)
    }

    /// Chooses an order for `group` alone. Choosing the one it has anyway takes back an earlier
    /// choice, so it follows a later change to everyone's.
    pub fn set_order(&mut self, group: &StreamGroup, order: Order) {
        self.addons.remove(manifest_id(group));
        if self.order_of(group) != order {
            self.addons.insert(manifest_id(group).to_owned(), order);
        }
    }

    /// Takes what Settings chose for every addon. `chosen` was read when the page was drawn, so
    /// the addons' own orders stay as they are here: the Sources sheet may have changed them since.
    pub fn choose(&mut self, chosen: Self) {
        let addons = std::mem::take(&mut self.addons);
        *self = Self { addons, ..chosen };
    }

    /// Whether the filters keep `source`. One that doesn't say its size or state is kept.
    pub fn keeps(&self, source: &StreamSource) -> bool {
        let too_big = self.max_gb > 0 && size_gb(source).is_some_and(|gb| gb > self.max_gb as f32);
        !(too_big || self.hide_unready && ready(source) == Some(false))
            && self.hdr.keeps(source)
            && self.resumes(source)
    }

    /// The language to listen in, when it is one Panorama can find in a label.
    pub fn spoken(&self) -> Option<Language> {
        Language::from_code(self.language.as_deref()?)
    }

    /// Whether a video may go on with `source`, the one it last played from. A file picked by
    /// hand stays picked, whatever its size, but a torrent shows this computer's address.
    pub fn resumes(&self, source: &StreamSource) -> bool {
        !(self.hide_torrents && super::torrent_ui::is_torrent(source))
    }

    /// Where a source stands, higher first. A source that can't start yet never leads one that
    /// can, unless every addon's own order was asked for. Even then one whose colours come out
    /// wrong here (`off_colour`) waits behind the others. `score` settles the rest.
    pub(super) fn rank(
        &self,
        source: &StreamSource,
        direct: bool,
        off_colour: bool,
        score: i32,
    ) -> Rank {
        let starts = starts(source, direct);
        let height = || Traits::of(source).height;
        match self.order {
            Order::Recommended => (0, Reverse(0), score),
            Order::Addon => (0, Reverse(u32::from(off_colour)), 0),
            Order::FullHd => (starts, Reverse(u32::from(height() != Some(1080))), score),
            Order::UltraHd => (starts, Reverse(u32::from(height() != Some(2160))), score),
            Order::Smallest => {
                let megabytes = size_gb(source).map_or(u32::MAX, |gb| (gb * 1024.0) as u32);
                (starts, Reverse(megabytes), score)
            }
        }
    }
}

/// Where a source stands among its own addon's, in the order that addon keeps. Even as the
/// addon lists them, what can't start yet waits behind what can, and dead torrents come last.
pub(super) fn own_rank(
    order: Order,
    source: &StreamSource,
    direct: bool,
    off_colour: bool,
    score: i32,
) -> Rank {
    let prefs = SourcePrefs {
        order,
        ..Default::default()
    };
    let (tier, by, score) = prefs.rank(source, direct, off_colour, score);
    match order {
        Order::Addon => (starts(source, direct), by, score),
        _ => (tier, by, score),
    }
}

/// Two for a source that can start, one for a link the provider has yet to fetch, none for a
/// torrent nobody seeds.
fn starts(source: &StreamSource, direct: bool) -> i8 {
    match ready(source) {
        _ if !direct => i8::from(!super::selection::dead(source)) * 2,
        Some(false) => 1,
        _ => 2,
    }
}

pub(super) type Rank = (i8, Reverse<u32>, i32);

/// The file's size in GB: what the addon states, else the first size its labels print.
pub fn size_gb(source: &StreamSource) -> Option<f32> {
    if let Some(bytes) = source.stream.behavior_hints.video_size.filter(|n| *n > 0) {
        return Some(bytes as f32 / (1u64 << 30) as f32);
    }
    [&source.name, &source.title, &source.description]
        .into_iter()
        .flatten()
        .find_map(|label| printed_gb(label))
}

/// The first "4.2 GB" in `label`. A speed, such as "8 MB/s", is not a size.
fn printed_gb(label: &str) -> Option<f32> {
    let label = label.to_uppercase();
    let units = [
        ("TIB", 1024.0),
        ("TB", 1024.0),
        ("GIB", 1.0),
        ("GB", 1.0),
        ("MIB", 1.0 / 1024.0),
        ("MB", 1.0 / 1024.0),
    ];
    let number = |c: char| c.is_ascii_digit() || matches!(c, '.' | ',');
    let mut rest = label.as_str();
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
        rest = &rest[start..];
        let (digits, after) = rest.split_at(rest.find(|c| !number(c)).unwrap_or(rest.len()));
        rest = after;
        let unit = units.iter().find_map(|(unit, gb)| {
            let tail = after.trim_start_matches(' ').strip_prefix(unit)?;
            let ends = !tail.starts_with(|c: char| c.is_alphanumeric() || c == '/');
            ends.then_some(gb)
        });
        if let Some(gb) = unit
            && let Ok(value) = digits.replace(',', ".").parse::<f32>()
            && value > 0.0
        {
            return Some(value * gb);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        performance::Taste,
        playback::selection::{SourceRef, automatic, recommended},
    };
    use panorama_core::addons::{StreamGroup, StreamState};

    fn source(stream: serde_json::Value, name: &str, title: &str) -> StreamSource {
        StreamSource {
            stream: serde_json::from_value(stream).unwrap(),
            name: Some(name.into()),
            title: Some(title.into()),
            description: None,
        }
    }

    fn link(name: &str, title: &str) -> StreamSource {
        source(
            serde_json::json!({ "url": "https://cdn.test/film.mkv" }),
            name,
            title,
        )
    }

    fn torrent(title: &str) -> StreamSource {
        source(
            serde_json::json!({ "infoHash": "a".repeat(40), "fileIdx": 0 }),
            "Torrentio",
            title,
        )
    }

    fn listed() -> Vec<StreamGroup> {
        vec![StreamGroup {
            addon: serde_json::from_value::<panorama_core::addons::AddonKey>("a#0".into()).unwrap(),
            name: "Addon".into(),
            embedded: false,
            state: StreamState::Ready(vec![
                link("[TB⏳] 1080p", "Film 1080p 4 GB"),
                link("[TB⚡] 720p", "Film 720p 1.5 GB"),
                link("[TB⚡] 2160p", "Film 2160p 58 GB"),
                link("[TB⚡] 1080p", "Film 1080p 9 GB"),
                torrent("Film 1080p\n👤 0 💾 2 GB"),
                torrent("Film 1080p\n👤 90 💾 3 GB"),
            ]),
        }]
    }

    fn order(sources: SourcePrefs) -> Vec<usize> {
        let taste = Taste {
            sources,
            ..Default::default()
        };
        let order = recommended(&listed(), &taste);
        order.iter().map(|at| at.stream).collect()
    }

    #[test]
    fn each_order_leads_with_what_it_names() {
        let by = |order_: Order| {
            order(SourcePrefs {
                order: order_,
                ..Default::default()
            })
        };
        // The ready link, then the seeded torrent; what can't start yet waits behind both, and
        // 58 GB is heavy enough to come after a light 720p.
        assert_eq!(by(Order::FullHd), [3, 5, 1, 2, 0, 4]);
        assert_eq!(by(Order::UltraHd)[0], 2);
        assert_eq!(by(Order::Smallest), [1, 5, 3, 2, 0, 4]);
        assert_eq!(by(Order::Addon), [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn filters_leave_out_only_what_says_it_breaks_them() {
        let kept = |prefs: SourcePrefs| {
            let mut kept = order(prefs);
            kept.sort_unstable();
            kept
        };
        let any = SourcePrefs::default();
        assert_eq!(
            kept(SourcePrefs {
                max_gb: 5,
                ..any.clone()
            }),
            [0, 1, 4, 5],
            "58 GB and 9 GB are over"
        );
        assert_eq!(
            kept(SourcePrefs {
                hide_unready: true,
                ..any.clone()
            }),
            [1, 2, 3, 4, 5]
        );
        assert_eq!(
            kept(SourcePrefs {
                hide_torrents: true,
                ..any.clone()
            }),
            [0, 1, 2, 3]
        );
        let magnet = format!("magnet:?xt=urn:btih:{}", "a".repeat(40));
        let magnet = source(serde_json::json!({ "url": magnet }), "Addon", "Film");
        let hidden = SourcePrefs {
            hide_torrents: true,
            ..any.clone()
        };
        assert!(any.keeps(&magnet) && !hidden.keeps(&magnet) && !hidden.resumes(&magnet));
        let unlabelled = link("Addon", "Film");
        assert!(SourcePrefs { max_gb: 1, ..any }.keeps(&unlabelled));
    }

    #[test]
    fn a_chosen_order_is_what_play_starts_with() {
        let taste = Taste {
            sources: SourcePrefs {
                order: Order::UltraHd,
                ..Default::default()
            },
            ..Default::default()
        };
        let first = Some(SourceRef {
            group: 0,
            stream: 2,
        });
        assert_eq!(automatic(&listed(), &taste), first);
    }

    #[test]
    fn sizes_are_read_as_addons_print_them() {
        let gb = |label: &str| printed_gb(label);
        assert_eq!(gb("Film 2160p 👤 12 💾 61.2 GB"), Some(61.2));
        assert_eq!(gb("720p 512MB"), Some(0.5));
        assert_eq!(gb("4,5 GiB"), Some(4.5));
        assert_eq!(gb("1080p at 8 MB/s"), None);
        assert_eq!(gb("8 MB/s, 3 GB"), Some(3.0));
        assert_eq!(gb("DDP5.1 10bit"), None);
        let mut stated = link("Addon", "Film 9 GB");
        stated.stream.behavior_hints.video_size = Some(2 << 30);
        assert_eq!(size_gb(&stated), Some(2.0));
    }

    #[test]
    fn saved_choices_survive_a_field_they_lack() {
        let prefs: SourcePrefs = serde_json::from_str(r#"{"order":"full_hd"}"#).unwrap();
        assert_eq!(prefs.order, Order::FullHd);
        assert!(!prefs.hide_torrents && prefs.addons.is_empty());
        assert!(!prefs.dedupe && prefs.hdr == HdrFilter::Any && prefs.language.is_none());
        // Nothing new is written until an addon has an order of its own.
        assert!(!serde_json::to_string(&prefs).unwrap().contains("addons"));
    }

    #[test]
    fn the_newer_choices_are_saved_and_an_unknown_language_is_any() {
        let prefs = SourcePrefs {
            dedupe: true,
            hdr: HdrFilter::NoDolbyVision,
            language: Some("ja".into()),
            ..Default::default()
        };
        let saved = serde_json::to_string(&prefs).unwrap();
        assert!(saved.contains(r#""hdr":"no_dolby_vision""#));
        assert_eq!(serde_json::from_str::<SourcePrefs>(&saved).unwrap(), prefs);
        assert_eq!(prefs.spoken(), Some(Language::Japanese));
        let other: SourcePrefs = serde_json::from_str(r#"{"language":"tlh"}"#).unwrap();
        assert_eq!(other.spoken(), None);
    }

    #[test]
    fn the_range_filter_leaves_out_only_what_names_it() {
        let kept = |hdr| {
            let prefs = SourcePrefs {
                hdr,
                ..Default::default()
            };
            ["SDR", "HDR10", "HDR10+", "DV", "DV HDR10", ""]
                .into_iter()
                .filter(|range| prefs.keeps(&link("Addon", &format!("Film 2160p {range}"))))
                .collect::<Vec<_>>()
        };
        assert_eq!(kept(HdrFilter::Any).len(), 6);
        assert_eq!(kept(HdrFilter::SdrOnly), ["SDR", ""]);
        assert_eq!(
            kept(HdrFilter::NoDolbyVision),
            ["SDR", "HDR10", "HDR10+", ""]
        );
    }

    #[test]
    fn a_language_goes_first_and_hides_nothing() {
        let groups = [StreamGroup {
            state: StreamState::Ready(vec![
                link("[TB⚡]", "Film 1080p"),
                link("[TB⚡]", "Film 1080p GERMAN"),
                link("[TB⚡]", "Film 720p FRENCH"),
                link("[TB⏳]", "Film 1080p VFF"),
                torrent("Film 1080p FRENCH 👤 0"),
            ]),
            ..listed().remove(0)
        }];
        let order = |language: Option<&str>| {
            let prefs = SourcePrefs {
                language: language.map(Into::into),
                ..Default::default()
            };
            let order = by(prefs, &groups).into_iter().map(|at| at.1);
            order.collect::<Vec<_>>()
        };
        assert_eq!(order(None), [0, 1, 2, 3, 4]);
        // Never one that can't start yet over one that can.
        assert_eq!(order(Some("fr")), [2, 0, 1, 3, 4]);
        assert_eq!(order(Some("de")), [1, 0, 2, 3, 4]);
        assert_eq!(order(Some("ko")), order(None));
    }

    fn aiostreams(streams: Vec<StreamSource>) -> StreamGroup {
        StreamGroup {
            addon: serde_json::from_value("com.aiostreams.viren070#1".into()).unwrap(),
            name: "My streams".into(),
            embedded: false,
            state: StreamState::Ready(streams),
        }
    }

    fn by(prefs: SourcePrefs, groups: &[StreamGroup]) -> Vec<(usize, usize)> {
        let taste = Taste {
            sources: prefs,
            ..Default::default()
        };
        let order = recommended(groups, &taste);
        order.iter().map(|at| (at.group, at.stream)).collect()
    }

    #[test]
    fn aiostreams_keeps_its_users_order_but_never_leads_with_what_cannot_start() {
        let StreamState::Ready(streams) = listed().remove(0).state else {
            unreachable!()
        };
        let groups = [aiostreams(streams)];
        // As listed, then the link still to be fetched, then the torrent nobody seeds.
        let kept = [(0, 1), (0, 2), (0, 3), (0, 5), (0, 0), (0, 4)];
        for order in Order::ALL {
            let prefs = SourcePrefs {
                order,
                ..Default::default()
            };
            assert_eq!(by(prefs, &groups), kept, "{order:?}");
        }
        // The user's filters still hold.
        let filtered = SourcePrefs {
            hide_unready: true,
            hide_torrents: true,
            ..Default::default()
        };
        assert_eq!(by(filtered, &groups), [(0, 1), (0, 2), (0, 3)]);
        // A slow connection doesn't pick a lighter one than the user sorted first.
        let heavy = [aiostreams(vec![
            link("[TB⚡] 2160p", "Film 2160p 58 GB"),
            link("[TB⚡] 720p", "Film 720p 1.5 GB"),
        ])];
        let taste = Taste {
            budget: Some(5.0),
            seconds: Some(7200.0),
            ..Default::default()
        };
        assert_eq!(automatic(&heavy, &taste), Some(SourceRef::default()));
    }

    #[test]
    fn an_addons_own_order_never_lifts_wrong_colours_over_another_addons_picture() {
        let groups = [
            aiostreams(vec![
                link("[TB⚡]", "Film 2160p DV"),
                link("[TB⏳]", "Film 1080p"),
            ]),
            StreamGroup {
                addon: serde_json::from_value("org.other".into()).unwrap(),
                name: "Other".into(),
                embedded: false,
                state: StreamState::Ready(vec![link("[TB⚡]", "Film 1080p")]),
            },
        ];
        let ranked = |order| {
            let taste = Taste {
                sources: SourcePrefs {
                    order,
                    ..Default::default()
                },
                legacy_renderer: true,
                ..Default::default()
            };
            (recommended(&groups, &taste).iter())
                .map(|at| (at.group, at.stream))
                .collect::<Vec<_>>()
        };
        // As listed, the link still to be fetched keeps its lead; the DV-only file stays last.
        assert_eq!(ranked(Order::Addon), [(0, 1), (1, 0), (0, 0)]);
    }

    #[test]
    fn an_order_chosen_for_one_addon_leaves_the_others_alone() {
        let one = |label: &str| link("[TB⚡]", label);
        let mut other = listed().remove(0);
        other.state = StreamState::Ready(vec![one("720p"), one("1080p 3 GB")]);
        let groups = [
            aiostreams(vec![one("720p 2 GB"), one("2160p 9 GB"), one("1080p 4 GB")]),
            other,
        ];
        let within = |prefs: &SourcePrefs, group: usize| {
            by(prefs.clone(), &groups)
                .into_iter()
                .filter(|at| at.0 == group)
                .map(|at| at.1)
                .collect::<Vec<_>>()
        };
        let mut prefs = SourcePrefs::default();
        assert_eq!(within(&prefs, 0), [0, 1, 2]);
        assert_eq!(within(&prefs, 1), [1, 0]);
        prefs.set_order(&groups[0], Order::UltraHd);
        assert_eq!(prefs.order_of(&groups[0]), Order::UltraHd);
        assert_eq!(prefs.order_of(&groups[1]), Order::Recommended);
        assert_eq!(within(&prefs, 0), [1, 2, 0]);
        assert_eq!(within(&prefs, 1), [1, 0]);
        prefs.set_order(&groups[1], Order::Addon);
        assert_eq!(within(&prefs, 1), [0, 1]);
        // The orders they would have anyway are no choice of their own.
        let mut back = prefs.clone();
        back.set_order(&groups[0], Order::Addon);
        back.set_order(&groups[1], Order::Recommended);
        assert_eq!(back, SourcePrefs::default());
        // Every source is listed once whatever the orders.
        let mut all = by(prefs.clone(), &groups);
        all.sort_unstable();
        assert_eq!(all, [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1)]);
        // A new configuration changes the address, and with it the key, but not the id.
        let mut moved = groups[0].clone();
        moved.addon = serde_json::from_value("com.aiostreams.viren070#2".into()).unwrap();
        assert_eq!(prefs.order_of(&moved), Order::UltraHd);
        let saved = serde_json::to_string(&prefs).unwrap();
        assert_eq!(serde_json::from_str::<SourcePrefs>(&saved).unwrap(), prefs);
    }

    #[test]
    fn a_choice_from_a_settings_page_drawn_earlier_keeps_the_addons_orders() {
        let groups = listed();
        // What the page's switch holds, from before the Sources sheet ordered an addon.
        let mut live = SourcePrefs::default();
        let switch = SourcePrefs {
            hide_torrents: true,
            ..live.clone()
        };
        live.set_order(&groups[0], Order::Smallest);
        live.choose(switch);
        assert!(live.hide_torrents);
        assert_eq!(live.order_of(&groups[0]), Order::Smallest);
        // Nor does an old page bring back an order taken away since.
        let old = live.clone();
        live.set_order(&groups[0], Order::Recommended);
        live.choose(old);
        assert!(live.addons.is_empty());
    }

    #[test]
    fn aiostreams_is_known_by_its_name_or_its_id() {
        let named = |id: &str, name: &str| StreamGroup {
            addon: serde_json::from_value(format!("{id}#0").into()).unwrap(),
            name: name.into(),
            embedded: false,
            state: StreamState::Empty,
        };
        let prefs = SourcePrefs::default();
        for group in [
            named("com.AIOStreams.viren070", "Mine"),
            named("self.hosted", "AIOStreams | ElfHosted"),
        ] {
            assert_eq!(prefs.order_of(&group), Order::Addon);
        }
        assert_eq!(
            prefs.order_of(&named("com.stremio.torrentio.addon", "Torrentio")),
            Order::Recommended
        );
    }
}
