use std::fmt;

use serde::{Deserialize, Serialize};

use super::compatibility::{Compatibility, ReleaseMetadata};
use crate::{
    addons::{StreamGroup, StreamSource, StreamState},
    torrent::TorrentSource,
};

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
            binge_group: hints.binge_group.clone(),
            file_name: (hints.filename.clone())
                .filter(|name| name.chars().count() <= MAX_FILE_NAME),
            file_size: hints.video_size,
        }
    }
}

/// The member's own copy of exactly the host's file, as `(group, stream)`. Anything less
/// certain is the member's to pick.
pub fn find_exact(release: &PartyRelease, groups: &[StreamGroup]) -> Option<(usize, usize)> {
    let host = ReleaseMetadata::from(release);
    ready(groups)
        .find(|(.., group, source)| {
            ReleaseMetadata::of(group, source).against(&host) == Compatibility::Exact
        })
        .map(|(group, stream, ..)| (group, stream))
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
