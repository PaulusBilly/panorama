use super::TorrentError;
use std::fmt;

/// Validated stream-addon torrent source. Debug never exposes tracker URLs.
#[derive(Clone)]
pub struct TorrentSource {
    pub(super) hash: String,
    pub(super) file_idx: Option<usize>,
    pub(super) dht: bool,
    /// The addon's `fileMustInclude` regular expressions, for a torrent without `fileIdx`.
    pub(super) file_must_include: Vec<String>,
    /// Season and episode being played, to find the episode in a season pack.
    pub(super) episode: Option<(u32, u32)>,
    /// The same episode counted from the show's start, for packs numbered that way.
    pub(super) absolute: Option<u32>,
    pub(super) season_length: Option<u32>,
    magnet: String,
    trackers: usize,
}

/// Most `fileMustInclude` patterns read, and the longest one.
const MAX_PATTERNS: usize = 8;
const MAX_PATTERN_CHARS: usize = 512;

impl TorrentSource {
    /// A `magnet:` link, as some addons send in a stream's `url`. Its trackers are kept, and
    /// DHT stays on as it would in any torrent client.
    pub fn from_magnet(uri: &str) -> Result<Self, TorrentError> {
        let url = url::Url::parse(uri).map_err(|_| TorrentError::InvalidSource)?;
        if url.scheme() != "magnet" {
            return Err(TorrentError::InvalidSource);
        }
        let mut hash = None;
        let mut sources = Vec::new();
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "xt" if hash.is_none() => {
                    hash = value
                        .strip_prefix("urn:btih:")
                        .or_else(|| value.strip_prefix("urn:BTIH:"))
                        .map(str::to_owned);
                }
                "tr" => sources.push(format!("tracker:{value}")),
                _ => {}
            }
        }
        let hash = hash.ok_or(TorrentError::InvalidSource)?;
        sources.push(format!("dht:{hash}"));
        Self::from_stream(&hash, None, &sources)
    }

    /// The addon's `fileMustInclude` patterns, bounded in number and length.
    pub fn with_file_must_include(mut self, patterns: &[String]) -> Self {
        self.file_must_include = patterns
            .iter()
            .filter(|pattern| !pattern.is_empty() && pattern.chars().count() <= MAX_PATTERN_CHARS)
            .take(MAX_PATTERNS)
            .cloned()
            .collect();
        self
    }

    /// The season and episode this source is played for.
    pub fn for_episode(mut self, season: u32, number: u32) -> Self {
        self.episode = Some((season, number));
        self
    }

    /// The episode counted from the show's first, and how many its season has, when the
    /// episode list is known.
    pub fn with_absolute(mut self, absolute: Option<u32>, season_length: Option<u32>) -> Self {
        self.absolute = absolute;
        self.season_length = season_length;
        self
    }

    /// Validate BTv1 hex/base32, filter addon sources, and encode magnet trackers.
    pub fn from_stream(
        info_hash: &str,
        file_idx: Option<u32>,
        sources: &[String],
    ) -> Result<Self, TorrentError> {
        let hash = normalize(info_hash).ok_or(TorrentError::InvalidSource)?;
        let dht = !sources.iter().any(|source| source.starts_with("tracker:"))
            || sources.iter().any(|source| {
                source
                    .strip_prefix("dht:")
                    .and_then(normalize)
                    .is_some_and(|value| value == hash)
            });
        let mut magnet = format!("magnet:?xt=urn:btih:{hash}");
        let mut trackers = 0;
        for source in sources {
            let Some(tracker) = source.strip_prefix("tracker:") else {
                continue;
            };
            if tracker.chars().take(2049).count() > 2048
                || tracker.chars().any(|ch| ch.is_control())
            {
                continue;
            }
            let Ok(url) = url::Url::parse(tracker) else {
                continue;
            };
            if !tracker.contains("://")
                || !matches!(url.scheme(), "udp" | "http" | "https")
                || url.host_str().is_none()
            {
                continue;
            }
            magnet.push_str("&tr=");
            magnet.extend(url::form_urlencoded::byte_serialize(tracker.as_bytes()));
            trackers += 1;
            if trackers == 20 {
                break;
            }
        }
        Ok(Self {
            hash,
            dht,
            file_idx: file_idx.map(|idx| idx as usize),
            file_must_include: Vec::new(),
            episode: None,
            absolute: None,
            season_length: None,
            magnet,
            trackers,
        })
    }

    /// Normalized lowercase hex info hash.
    pub fn info_hash(&self) -> &str {
        &self.hash
    }

    /// Magnet URI containing credentials; do not log this value.
    pub fn magnet_uri(&self) -> &str {
        &self.magnet
    }
}

impl fmt::Debug for TorrentSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TorrentSource")
            .field("info_hash", &"<redacted>")
            .field("file_idx", &self.file_idx)
            .field("tracker_count", &self.trackers)
            .finish()
    }
}

fn normalize(hash: &str) -> Option<String> {
    if hash.len() == 40 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Some(hash.to_ascii_lowercase());
    }
    if hash.len() != 32 {
        return None;
    }
    let mut decoded = Vec::with_capacity(20);
    let (mut bits, mut value) = (0, 0u32);
    for byte in hash.bytes() {
        let digit = match byte.to_ascii_uppercase() {
            b'A'..=b'Z' => byte.to_ascii_uppercase() - b'A',
            b'2'..=b'7' => byte - b'2' + 26,
            _ => return None,
        };
        value = (value << 5) | u32::from(digit);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            decoded.push((value >> bits) as u8);
            value &= (1 << bits) - 1;
        }
    }
    Some(decoded.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod debug_tests {
    use super::*;

    #[test]
    fn debug_output_never_contains_the_hash_or_trackers() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let sources = vec![
            format!("dht:{hash}"),
            "tracker:udp://tracker.invalid:6969/secret-path".to_owned(),
        ];
        let source = TorrentSource::from_stream(hash, Some(1), &sources).unwrap();
        let text = format!("{source:?} {source:#?}");
        assert!(!text.contains(hash) && !text.contains("tracker.invalid"));
    }

    #[test]
    fn a_magnet_link_keeps_its_hash_and_trackers_with_dht_on() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let source = TorrentSource::from_magnet(&format!(
            "magnet:?xt=urn:btih:{}&dn=Film&tr=udp%3A%2F%2Ftracker.invalid%3A6969",
            hash.to_uppercase()
        ))
        .unwrap();
        assert_eq!(source.info_hash(), hash);
        assert!(source.dht);
        assert_eq!(source.trackers, 1);
        assert!(source.magnet_uri().contains("tracker.invalid"));
        for invalid in [
            "magnet:?dn=Film",
            "https://example.invalid/?xt=urn:btih:abc",
            "magnet:?xt=urn:btih:xyz",
        ] {
            assert!(TorrentSource::from_magnet(invalid).is_err(), "{invalid}");
        }
    }
}
