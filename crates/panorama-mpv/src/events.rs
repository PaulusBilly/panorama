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
                dolby_vision_profile: entry.get("dolby-vision-profile").integer(),
                hearing_impaired: entry.get("hearing-impaired").flag(),
                selected: entry.get("selected").flag(),
            })
        })
        .collect()
}

pub(crate) struct Properties {
    cache: CacheState,
    /// The cache changed since it was last reported. mpv sends its parts one by one, so they are
    /// gathered into one event.
    cache_changed: bool,
    dropped: DroppedFrames,
    /// Channels in the film's decoded sound, and in what the output takes.
    pub(crate) source_channels: Option<i64>,
    pub(crate) output_channels: Option<i64>,
}

impl Default for Properties {
    fn default() -> Self {
        Self {
            cache: CacheState {
                playback_speed: 1.0,
                ..Default::default()
            },
            cache_changed: false,
            dropped: DroppedFrames::default(),
            source_channels: None,
            output_channels: None,
        }
    }
}

fn count(value: &Node) -> Option<u64> {
    value.integer().and_then(|count| u64::try_from(count).ok())
}

impl Properties {
    pub(crate) fn cache_changed(&self) -> bool {
        self.cache_changed
    }

    /// The cache as it now is, if it changed since the last report.
    pub(crate) fn cache_event(&mut self) -> Option<PlayerEvent> {
        std::mem::take(&mut self.cache_changed)
            .then(|| PlayerEvent::DemuxerCacheState(self.cache.clone()))
    }

    /// Takes one part of the cache; `false` for any other property.
    fn cache_part(&mut self, name: &str, value: &Node) -> bool {
        match name {
            "demuxer-cache-duration" => self.cache.buffered_seconds = value.number(),
            "demuxer-cache-time" => self.cache.cache_end_seconds = value.number(),
            "demuxer-cache-state" => self.cache.forward_bytes = value.get("fw-bytes").integer(),
            "cache-speed" => self.cache.input_bytes_per_second = value.number(),
            "speed" => self.cache.playback_speed = value.number().unwrap_or(1.0),
            _ => return false,
        }
        self.cache_changed = true;
        true
    }

    /// What a property's new value means. A changed cache goes out before any other event, or
    /// from [`cache_event`](Self::cache_event) once mpv has nothing more to say.
    pub(crate) fn event(&mut self, name: &str, value: Node) -> Vec<PlayerEvent> {
        if self.cache_part(name, &value) {
            return Vec::new();
        }
        let mut events = Vec::from_iter(self.cache_event());
        let event = match name {
            "time-pos" => PlayerEvent::TimePos(value.number()),
            "duration" => PlayerEvent::Duration(value.number()),
            "eof-reached" => PlayerEvent::EofReached(value.flag()),
            "pause" => {
                self.cache.paused = value.flag();
                events.clear();
                events.push(PlayerEvent::DemuxerCacheState(self.cache.clone()));
                PlayerEvent::Pause(value.flag())
            }
            "paused-for-cache" => {
                self.cache.buffering = value.flag();
                events.clear();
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
            "audio-params/channel-count" => {
                self.source_channels = value.integer();
                return events;
            }
            "audio-out-params/channel-count" => {
                self.output_channels = value.integer();
                return events;
            }
            "sub-text/ass" => PlayerEvent::SubText(value.string().map(|text| cue_text(&text))),
            "sub-start/full" => PlayerEvent::SubStart(value.number()),
            "sub-end/full" => PlayerEvent::SubEnd(value.number()),
            _ => return events,
        };
        events.push(event);
        events
    }
}

/// A cue as plain text, as mpv's own `sub-text` has it, but with the position its line asks for
/// kept in front: `sub-text` drops the `{\an8}` that moves a line clear of a caption on screen.
fn cue_text(ass: &str) -> String {
    let lines: Vec<_> = ass.split('\n').filter_map(cue_line).collect();
    lines.join("\n")
}

fn cue_line(ass: &str) -> Option<String> {
    let mut plain = String::new();
    let mut position = None;
    let (mut drawing, mut placed) = (false, false);
    // Once one brace goes unclosed none after it can close, so the line isn't searched again.
    let mut unclosed = false;
    let mut rest = ass;
    while let Some(next) = rest.chars().next() {
        if next == '{' && !unclosed {
            let Some(end) = rest.find('}') else {
                unclosed = true;
                continue;
            };
            for tag in rest[1..end].split('\\').skip(1) {
                // Coordinates of the film's own picture: the alignment is only their anchor.
                placed |= tag.starts_with("pos(");
                let digit = tag.strip_prefix("an").and_then(|tag| tag.bytes().next());
                if let Some(digit @ b'1'..=b'9') = digit {
                    // The first counts, as in libass.
                    position.get_or_insert(digit);
                } else if let Some(level) = tag.strip_prefix('p') {
                    // `\p1` draws shapes until `\p0`; `\pos` and `\pbo` are other tags.
                    if level.bytes().all(|byte| byte.is_ascii_digit()) {
                        drawing = level.bytes().any(|byte| byte != b'0');
                    }
                }
            }
            rest = &rest[end + 1..];
            continue;
        }
        let (text, len) = match rest.as_bytes() {
            [b'\\', b'N' | b'n', ..] => ('\n', 2),
            [b'\\', b'h', ..] => (' ', 2),
            _ => (next, next.len_utf8()),
        };
        if !drawing || (next == '\\' && len == 2) {
            plain.push(text);
        }
        rest = &rest[len..];
    }
    if plain.trim_matches([' ', '\t']).is_empty() {
        return None;
    }
    Some(match position.filter(|_| !placed) {
        // On each of its lines, as the next event's follow with nothing between them.
        Some(digit) => plain
            .split('\n')
            .filter(|line| !line.trim().is_empty())
            .map(|line| format!("{{\\an{}}}{line}", char::from(digit)))
            .collect::<Vec<_>>()
            .join("\n"),
        None => plain,
    })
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
            ("dolby-vision-profile", Node::Integer(5)),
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
                dolby_vision_profile: Some(5),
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
    fn a_cue_keeps_its_position_and_loses_every_other_tag() {
        for (ass, plain) in [
            ("Apa kabar", "Apa kabar"),
            (r"{\an8}On the sign", r"{\an8}On the sign"),
            (r"{\i1}So{\i0}\Nit goes", "So\nit goes"),
            (r"{\an8\i1}Up{\i0} here", r"{\an8}Up here"),
            (r"{\i1}{\an3\an9}Low", r"{\an3}Low"),
            (r"{\an8}No\Nentry", "{\\an8}No\n{\\an8}entry"),
            (r"{\an1}{\pos(1,2)}Still text", "Still text"),
            (r"{\p1}m 0 0 l 1 1{\p0}After", "After"),
            (r"Two\hwords", "Two words"),
            ("{open", "{open"),
            (r"{\an0}Nowhere", "Nowhere"),
            (r"{\an8}", ""),
            ("", ""),
        ] {
            assert_eq!(cue_text(ass), plain, "{ass}");
        }
        assert_eq!(
            cue_text("{\\an8}SIGN\n{\\an2}  \nSpoken"),
            "{\\an8}SIGN\nSpoken"
        );
    }

    #[test]
    fn a_cue_full_of_unclosed_braces_is_kept_and_read_once() {
        // Searching again from every brace would take minutes at this length.
        let braces = "{".repeat(1 << 20);
        assert_eq!(cue_text(&braces), braces);
        assert_eq!(cue_text("{\\an8}a{b\\Nc"), "{\\an8}a{b\n{\\an8}c");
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
    fn the_parts_of_the_cache_arrive_as_one_event_ahead_of_whatever_follows() {
        let parts = [
            ("demuxer-cache-state", Node::None),
            ("demuxer-cache-duration", Node::Double(3.0)),
            ("demuxer-cache-time", Node::Double(45.0)),
            ("cache-speed", Node::Double(1e6)),
        ];
        let mut properties = Properties::default();
        for (name, value) in parts.clone() {
            assert_eq!(properties.event(name, value), []);
        }
        let whole = CacheState {
            buffered_seconds: Some(3.0),
            cache_end_seconds: Some(45.0),
            input_bytes_per_second: Some(1e6),
            playback_speed: 1.0,
            ..Default::default()
        };
        assert_eq!(
            properties.event("time-pos", Node::Double(42.0)),
            [
                PlayerEvent::DemuxerCacheState(whole.clone()),
                PlayerEvent::TimePos(Some(42.0))
            ]
        );
        assert!(!properties.cache_changed());
        assert_eq!(properties.cache_event(), None);
        // With nothing after it, the last part still gets out.
        properties.event("cache-speed", Node::Double(1e6));
        assert!(properties.cache_changed());
        assert_eq!(
            properties.cache_event(),
            Some(PlayerEvent::DemuxerCacheState(whole))
        );
    }

    #[test]
    fn unavailable_cache_resets_measurements() {
        let mut properties = Properties::default();
        properties.event("demuxer-cache-duration", Node::Double(3.0));
        properties.event("demuxer-cache-duration", Node::None);
        let event = properties.cache_event();
        assert!(
            matches!(&event, Some(PlayerEvent::DemuxerCacheState(s)) if s.buffered_seconds.is_none() && s.playback_speed == 1.0)
        );
        properties.event("pause", Node::Flag(true));
        properties.event("cache-speed", Node::Double(1_000_000.0));
        let event = properties.cache_event();
        assert!(
            matches!(&event, Some(PlayerEvent::DemuxerCacheState(s)) if s.paused && s.input_bytes_per_second == Some(1_000_000.0))
        );
    }
}
