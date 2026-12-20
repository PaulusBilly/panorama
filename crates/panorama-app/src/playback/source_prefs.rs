//! How the user wants sources picked: which to play first, and which to leave out.
use super::{selection::ready, traits::Traits};
use panorama_core::addons::StreamSource;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourcePrefs {
    pub order: Order,
    /// The largest file to play, in GB; zero is any size.
    pub max_gb: u32,
    pub hide_unready: bool,
    pub hide_torrents: bool,
}

impl SourcePrefs {
    /// Whether the filters keep `source`. One that doesn't say its size or state is kept.
    pub fn keeps(&self, source: &StreamSource) -> bool {
        let too_big = self.max_gb > 0 && size_gb(source).is_some_and(|gb| gb > self.max_gb as f32);
        !(too_big || self.hide_unready && ready(source) == Some(false)) && self.resumes(source)
    }

    /// Whether a video may go on with `source`, the one it last played from. A file picked by
    /// hand stays picked, whatever its size, but a torrent shows this computer's address.
    pub fn resumes(&self, source: &StreamSource) -> bool {
        !(self.hide_torrents && super::torrent_ui::is_torrent(source))
    }

    /// Where a source stands, higher first. A source that can't start yet never leads one that
    /// can, unless the addon's own order says so. `score` settles the rest.
    pub(super) fn rank(&self, source: &StreamSource, direct: bool, score: i32) -> Rank {
        let starts = match ready(source) {
            _ if !direct => i8::from(!super::selection::dead(source)) * 2,
            Some(false) => 1,
            _ => 2,
        };
        let height = || Traits::of(source).height;
        match self.order {
            Order::Recommended => (0, Reverse(0), score),
            Order::Addon => (0, Reverse(0), 0),
            Order::FullHd => (starts, Reverse(u32::from(height() != Some(1080))), score),
            Order::UltraHd => (starts, Reverse(u32::from(height() != Some(2160))), score),
            Order::Smallest => {
                let megabytes = size_gb(source).map_or(u32::MAX, |gb| (gb * 1024.0) as u32);
                (starts, Reverse(megabytes), score)
            }
        }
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
        playback::selection::{Advice, SourceRef, automatic, recommended},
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
        // The ready link, then the seeded torrent; what can't start yet waits behind both.
        assert_eq!(by(Order::FullHd), [3, 5, 2, 1, 0, 4]);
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
            kept(SourcePrefs { max_gb: 5, ..any }),
            [0, 1, 4, 5],
            "58 GB and 9 GB are over"
        );
        assert_eq!(
            kept(SourcePrefs {
                hide_unready: true,
                ..any
            }),
            [1, 2, 3, 4, 5]
        );
        assert_eq!(
            kept(SourcePrefs {
                hide_torrents: true,
                ..any
            }),
            [0, 1, 2, 3]
        );
        let magnet = format!("magnet:?xt=urn:btih:{}", "a".repeat(40));
        let magnet = source(serde_json::json!({ "url": magnet }), "Addon", "Film");
        let hidden = SourcePrefs {
            hide_torrents: true,
            ..any
        };
        assert!(any.keeps(&magnet) && !hidden.keeps(&magnet) && !hidden.resumes(&magnet));
        let unlabelled = link("Addon", "Film");
        assert!(SourcePrefs { max_gb: 1, ..any }.keeps(&unlabelled));
    }

    #[test]
    fn a_chosen_order_is_what_play_starts_with() {
        let advice = Advice {
            taste: Taste {
                sources: SourcePrefs {
                    order: Order::UltraHd,
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let first = Some(SourceRef {
            group: 0,
            stream: 2,
        });
        assert_eq!(automatic(&listed(), &advice), first);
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
        assert!(!prefs.hide_torrents);
    }
}
