use std::fmt;

use serde::{Deserialize, Serialize};

use super::compatibility::{Compatibility, ReleaseMetadata};
use crate::{
    addons::{StreamGroup, StreamSource, StreamState},
    torrent::TorrentSource,
};

/// Characters a release may carry. A friend drops the party over a longer one, so
/// [`PartyRelease::of`] stays within them.
pub(super) const MAX_LABEL: usize = 5000;
pub(super) const MAX_BINGE_GROUP: usize = 200;
pub(super) const MAX_FILE_NAME: usize = 500;

/// A stream's identity across installs that share one account: debrid links change on every
/// lookup while their labels hold, and a torrent is the same file from any addon.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartyRelease {
    /// The manifest id. An `AddonKey`'s suffix is salted per install, so it never matches.
    pub addon: String,
    pub torrent: Option<TorrentRef>,
    /// `name\ntitle\ndescription`, as the addon printed them.
    pub label: String,
    pub binge_group: Option<String>,
    /// The video's file name and size in bytes, where the addon gives them. Debrid addons name
    /// no torrent, and their labels carry a cache mark and an age that change between lookups.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_size: Option<u64>,
    /// The torrent behind a debrid link, where the link names it, so a friend with a debrid
    /// account of their own can find it there. Never played peer to peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached: Option<TorrentRef>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TorrentRef {
    /// 40 lowercase hex characters.
    pub info_hash: String,
    /// `None` lets the engine pick the file.
    pub file_idx: Option<u16>,
}

impl fmt::Debug for PartyRelease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PartyRelease")
            .field("torrent", &self.torrent.is_some())
            .finish_non_exhaustive()
    }
}

impl PartyRelease {
    pub fn of(group: &StreamGroup, source: &StreamSource) -> Self {
        let hints = &source.stream.behavior_hints;
        Self {
            addon: manifest_id(group).to_owned(),
            torrent: torrent_of(source),
            label: label(source),
            binge_group: (hints.binge_group.clone())
                .filter(|group| group.chars().count() <= MAX_BINGE_GROUP),
            file_name: (hints.filename.clone())
                .filter(|name| name.chars().count() <= MAX_FILE_NAME),
            file_size: hints.video_size,
            cached: cached_of(source),
        }
    }
}

/// The member's own copy of exactly the host's file, as `(group, stream)`. Anything less
/// certain is the member's to pick.
pub fn find_exact(release: &PartyRelease, groups: &[StreamGroup]) -> Option<(usize, usize)> {
    exact(release, groups)
        .next()
        .map(|(group, stream, _)| (group, stream))
}

/// Every stream in `groups` that is the host's own file, with where it stands.
pub fn exact<'a>(
    release: &PartyRelease,
    groups: &'a [StreamGroup],
) -> impl Iterator<Item = (usize, usize, &'a StreamSource)> {
    let host = ReleaseMetadata::from(release);
    ready(groups)
        .filter(move |(.., group, source)| {
            ReleaseMetadata::of(group, source).against(&host) == Compatibility::Exact
        })
        .map(|(group, stream, _, source)| (group, stream, source))
}

type Candidate<'a> = (usize, usize, &'a StreamGroup, &'a StreamSource);

fn ready(groups: &[StreamGroup]) -> impl Iterator<Item = Candidate<'_>> {
    groups.iter().enumerate().flat_map(|(at, group)| {
        let streams = match &group.state {
            StreamState::Ready(streams) => streams.as_slice(),
            _ => &[],
        };
        streams
            .iter()
            .enumerate()
            .map(move |(index, source)| (at, index, group, source))
    })
}

fn manifest_id(group: &StreamGroup) -> &str {
    let key = group.addon.as_str();
    key.split_once('#').map_or(key, |(id, _)| id)
}

/// Kept equal to the app's `LastSource` label so a host and a member build the same one.
fn label(source: &StreamSource) -> String {
    [&source.name, &source.title, &source.description]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n")
        .chars()
        .take(MAX_LABEL)
        .collect()
}

fn torrent_of(source: &StreamSource) -> Option<TorrentRef> {
    let value = serde_json::to_value(&source.stream).ok()?;
    let file_idx = match value.get("fileIdx") {
        None | Some(serde_json::Value::Null) => None,
        Some(index) => Some(u16::try_from(index.as_u64()?).ok()?),
    };
    let hash = value.get("infoHash")?.as_str()?;
    let source = TorrentSource::from_stream(hash, None, &[]).ok()?;
    Some(TorrentRef {
        info_hash: source.info_hash().to_owned(),
        file_idx,
    })
}

/// The torrent a debrid link resolves, read from the two link shapes that name it:
/// AIOStreams' `/api/v1/debrid/playback/{auth}/{fallback}/{file}/{meta}/{name}`, whose `file`
/// is URL-safe base64 JSON, and Torrentio's `/resolve/{service}/{key}/{hash}/{entry}/{index}`.
fn cached_of(source: &StreamSource) -> Option<TorrentRef> {
    let value = serde_json::to_value(&source.stream).ok()?;
    let url = url::Url::parse(value.get("url")?.as_str()?).ok()?;
    let parts = url.path_segments()?.collect::<Vec<_>>();
    let (hash, file_idx) = if let Some(at) = parts
        .windows(4)
        .position(|w| w == ["api", "v1", "debrid", "playback"])
    {
        let file = parts.get(at + 6)?;
        let info = serde_json::from_slice::<serde_json::Value>(&base64url(file)?).ok()?;
        let index = info.get("fileIndex").and_then(serde_json::Value::as_u64);
        (info.get("hash")?.as_str()?.to_owned(), index)
    } else {
        let at = parts.iter().position(|part| *part == "resolve")?;
        let index = parts.get(at + 5).and_then(|index| index.parse().ok());
        ((*parts.get(at + 3)?).to_owned(), index)
    };
    let source = TorrentSource::from_stream(&hash, None, &[]).ok()?;
    Some(TorrentRef {
        info_hash: source.info_hash().to_owned(),
        file_idx: file_idx.and_then(|index| u16::try_from(index).ok()),
    })
}

/// URL-safe base64, padded or not.
fn base64url(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=');
    if text.len() > 4096 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut held) = (0u32, 0u32);
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
            bits &= (1 << held) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(url: &str) -> StreamSource {
        StreamSource {
            stream: serde_json::from_value(serde_json::json!({ "url": url })).unwrap(),
            name: Some("TB".into()),
            title: None,
            description: None,
        }
    }

    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn an_aiostreams_link_names_its_torrent_and_file() {
        let info = serde_json::json!({ "type": "torrent", "hash": HASH, "fileIndex": 3 });
        let file = encode(&serde_json::to_vec(&info).unwrap());
        let url = format!(
            "https://aio.example/api/v1/debrid/playback/AUTH/-/{file}/tt0111161/Film.2160p.mkv"
        );
        let cached = cached_of(&source(&url)).unwrap();
        assert_eq!(cached.info_hash, HASH);
        assert_eq!(cached.file_idx, Some(3));
    }

    #[test]
    fn a_torrentio_link_names_its_torrent_and_file() {
        let url = format!("https://torrentio.example/resolve/torbox/KEY/{HASH}/null/2/Film.mkv");
        let cached = cached_of(&source(&url)).unwrap();
        assert_eq!(
            (cached.info_hash.as_str(), cached.file_idx),
            (HASH, Some(2))
        );
    }

    #[test]
    fn other_links_name_nothing() {
        assert!(cached_of(&source("https://cdn.example/film.mkv")).is_none());
        // AIOStreams swaps a long description for a server-side key, which names nothing.
        let url = "https://aio.example/api/v1/debrid/playback/AUTH/-/k3y/tt1/Film.mkv";
        assert!(cached_of(&source(url)).is_none());
    }

    fn encode(bytes: &[u8]) -> String {
        const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let n =
                chunk.iter().fold(0u32, |n, b| (n << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
            for i in 0..=chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            }
        }
        out
    }
}
