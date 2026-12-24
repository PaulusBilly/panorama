use crate::{AudioDevice, CacheState, Chapter, DroppedFrames, PlayerEvent, Track, TrackKind};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Node {
    None,
    String(String),
    Flag(bool),
    Integer(i64),
    Double(f64),
    Array(Vec<Node>),
    Map(Vec<(String, Node)>),
}

impl Node {
    pub(crate) fn get(&self, key: &str) -> &Self {
        if let Self::Map(entries) = self {
            for (name, value) in entries {
                if name == key {
                    return value;
                }
            }
        }
        &Self::None
    }

    pub(crate) fn string(&self) -> Option<String> {
        match self {
            Self::String(s) => Some(s.clone()),
            _ => None,
        }
    }

    fn flag(&self) -> bool {
        matches!(self, Self::Flag(true))
    }

    pub(crate) fn number(&self) -> Option<f64> {
        match self {
            Self::Double(v) if v.is_finite() => Some(*v),
            Self::Integer(v) => Some(*v as f64),
            _ => None,
        }
    }

    pub(crate) fn integer(&self) -> Option<i64> {
        match self {
            Self::Integer(v) => Some(*v),
            _ => None,
        }
    }
}

pub(crate) fn tracks(node: &Node) -> Vec<Track> {
    let Node::Array(entries) = node else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let id = entry.get("id").integer()?;
            let kind = match entry.get("type").string()?.as_str() {
                "audio" => TrackKind::Audio,
                "video" => TrackKind::Video,
                "sub" => TrackKind::Subtitle,
                _ => return None,
            };
            Some(Track {
                id,
                kind,
                title: entry.get("title").string(),
                lang: entry.get("lang").string(),
                codec: entry.get("codec").string(),
                default: entry.get("default").flag(),
                forced: entry.get("forced").flag(),
                external: entry.get("external").flag(),
                source: entry
                    .get("external-filename")
                    .string()
                    .map(|url| fingerprint(&url)),
                hearing_impaired: entry.get("hearing-impaired").flag(),
                selected: entry.get("selected").flag(),
            })
        })
        .collect()
}

pub(crate) struct Properties {
    cache: CacheState,
    dropped: DroppedFrames,
}

impl Default for Properties {
    fn default() -> Self {
        Self {
            cache: CacheState {
                playback_speed: 1.0,
                ..Default::default()
            },
            dropped: DroppedFrames::default(),
        }
    }
}

fn count(value: &Node) -> Option<u64> {
    value.integer().and_then(|count| u64::try_from(count).ok())
}

impl Properties {
    pub(crate) fn event(&mut self, name: &str, value: Node) -> Vec<PlayerEvent> {
        let mut events = Vec::new();
        let event = match name {
            "time-pos" => PlayerEvent::TimePos(value.number()),
            "duration" => PlayerEvent::Duration(value.number()),
            "eof-reached" => PlayerEvent::EofReached(value.flag()),
            "pause" => {
                self.cache.paused = value.flag();
                events.push(PlayerEvent::DemuxerCacheState(self.cache.clone()));
                PlayerEvent::Pause(value.flag())
            }
            "paused-for-cache" => {
                self.cache.buffering = value.flag();
                events.push(PlayerEvent::DemuxerCacheState(self.cache.clone()));
                PlayerEvent::PausedForCache(value.flag())
            }
            "cache-buffering-state" => PlayerEvent::CacheBufferingState(value.number()),
            "current-vo" => PlayerEvent::VideoOutput(value.string()),
            "container-fps" => PlayerEvent::FrameRate(value.number()),
            "frame-drop-count" => {
                self.dropped.output = count(&value);
                PlayerEvent::FramesDropped(self.dropped)
            }
            "decoder-frame-drop-count" => {
                self.dropped.decoder = count(&value);
                PlayerEvent::FramesDropped(self.dropped)
            }
            "hwdec-current" => PlayerEvent::HwdecCurrent(value.string()),
            "track-list" => PlayerEvent::TrackList(tracks(&value)),
            "chapter-list" => PlayerEvent::Chapters(chapters(&value)),
            "audio-device-list" => {
                let devices = if let Node::Array(entries) = value {
                    entries
                        .iter()
                        .filter_map(|entry| {
                            Some(AudioDevice {
                                name: entry.get("name").string()?,
                                description: entry.get("description").string()?,
                            })
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                PlayerEvent::AudioDeviceList(devices)
            }
            "sub-text" => PlayerEvent::SubText(value.string()),
            "sub-start/full" => PlayerEvent::SubStart(value.number()),
            "sub-end/full" => PlayerEvent::SubEnd(value.number()),
            _ => {
                match name {
                    "demuxer-cache-duration" => self.cache.buffered_seconds = value.number(),
                    "demuxer-cache-time" => self.cache.cache_end_seconds = value.number(),
                    "demuxer-cache-state" => {
                        self.cache.forward_bytes = value.get("fw-bytes").integer()
                    }
                    "cache-speed" => self.cache.input_bytes_per_second = value.number(),
                    "speed" => self.cache.playback_speed = value.number().unwrap_or(1.0),
                    _ => return events,
                }
                PlayerEvent::DemuxerCacheState(self.cache.clone())
            }
        };
        events.push(event);
        events
    }
}

/// At most this many chapters are kept; a file listing more is not marking scenes.
const MAX_CHAPTERS: usize = 256;

pub(crate) fn chapters(node: &Node) -> Vec<Chapter> {
    let Node::Array(entries) = node else {
        return Vec::new();
    };
    entries
        .iter()
        .take(MAX_CHAPTERS)
        .filter_map(|entry| {
            let time = entry.get("time").number()?;
            let title = entry
                .get("title")
                .string()
                .map(|title| title.chars().take(120).collect());
            Some(Chapter { time, title })
        })
        .collect()
}

/// The [`crate::Track::source`] of a subtitle added by this URL, for one that is added by another
/// address than the one everyone else knows it by.
pub fn subtitle_source(url: &str) -> u64 {
    fingerprint(url)
}

/// FNV-1a: stable across platforms and builds, unlike the standard hasher.
pub(crate) fn fingerprint(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_parse_owned_node_tree_and_ignore_malformed_entries() {
        let fields = [
            ("id", Node::Integer(7)),
            ("type", Node::String("sub".into())),
            ("title", Node::String("SDH".into())),
            ("lang", Node::String("en".into())),
            ("codec", Node::String("subrip".into())),
            ("default", Node::Flag(true)),
            ("forced", Node::Flag(false)),
            ("external", Node::Flag(true)),
            ("hearing-impaired", Node::Flag(true)),
            ("selected", Node::Flag(true)),
        ];
        let node = Node::Array(vec![
            Node::Map(fields.into_iter().map(|(k, v)| (k.into(), v)).collect()),
            Node::None,
        ]);
        let parsed = tracks(&node);
        assert_eq!(
            parsed,
            vec![Track {
                id: 7,
                kind: TrackKind::Subtitle,
                title: Some("SDH".into()),
                lang: Some("en".into()),
                codec: Some("subrip".into()),
                default: true,
                forced: false,
                external: true,
                source: None,
                hearing_impaired: true,
                selected: true
            }]
        );
        assert!(tracks(&Node::None).is_empty());
    }

    #[test]
    fn chapters_keep_their_time_and_title_and_skip_malformed_entries() {
        let chapter = |time: Node, title: Option<&str>| {
            Node::Map(
                [("time".to_owned(), time)]
                    .into_iter()
                    .chain(title.map(|title| ("title".to_owned(), Node::String(title.into()))))
                    .collect(),
            )
        };
        let node = Node::Array(vec![
            chapter(Node::Double(0.0), Some("Intro")),
            chapter(Node::Double(f64::NAN), Some("Broken")),
            chapter(Node::Double(92.5), None),
        ]);
        assert_eq!(
            chapters(&node),
            vec![
                Chapter {
                    time: 0.0,
                    title: Some("Intro".into())
                },
                Chapter {
                    time: 92.5,
                    title: None
                }
            ]
        );
        assert!(chapters(&Node::None).is_empty());
    }

    #[test]
    fn eof_reached_parses_flags_and_unavailable_values() {
        let mut properties = Properties::default();
        for (value, expected) in [
            (Node::Flag(false), false),
            (Node::Flag(true), true),
            (Node::None, false),
        ] {
            assert_eq!(
                properties.event("eof-reached", value),
                vec![PlayerEvent::EofReached(expected)]
            );
        }
    }

    #[test]
    fn dropped_frames_keep_both_counters_and_unknown_is_not_zero() {
        let mut properties = Properties::default();
        let mut last = |name, value| match properties.event(name, value).pop() {
            Some(PlayerEvent::FramesDropped(dropped)) => dropped,
            other => panic!("{other:?}"),
        };
        let first = last("frame-drop-count", Node::Integer(4));
        assert_eq!((first.output, first.decoder), (Some(4), None));
        let both = last("decoder-frame-drop-count", Node::Integer(2));
        assert_eq!((both.output, both.decoder), (Some(4), Some(2)));
        let gone = last("frame-drop-count", Node::None);
        assert_eq!((gone.output, gone.decoder), (None, Some(2)));
    }

    #[test]
    fn unavailable_cache_resets_measurements() {
        let mut properties = Properties::default();
        properties.event("demuxer-cache-duration", Node::Double(3.0));
        let events = properties.event("demuxer-cache-duration", Node::None);
        assert!(
            matches!(&events[0], PlayerEvent::DemuxerCacheState(s) if s.buffered_seconds.is_none() && s.playback_speed == 1.0)
        );
        properties.event("pause", Node::Flag(true));
        let events = properties.event("cache-speed", Node::Double(1_000_000.0));
        assert!(
            matches!(&events[0], PlayerEvent::DemuxerCacheState(s) if s.paused && s.input_bytes_per_second == Some(1_000_000.0))
        );
    }
}
