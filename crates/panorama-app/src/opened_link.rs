//! Links the system hands Panorama: a watch party invite, a `stremio://` addon link, or a
//! `magnet:` link. Every one is read here first, so nothing else from a clicked link reaches
//! the app.

/// The longest link accepted; real ones are far shorter.
const MAX_LEN: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenedLink {
    /// `panorama://party/...` or `panorama://join/...`.
    Party(String),
    /// An addon to preview on the Addons screen before anything installs.
    Addon(String),
    /// A torrent to play.
    Magnet(Magnet),
}

#[derive(Clone, PartialEq, Eq)]
pub struct Magnet {
    /// The whole link, as the torrent engine reads it.
    pub link: String,
    /// The BitTorrent v1 hash, 40 lowercase hex digits.
    pub hash: String,
    /// The `dn` the link names the torrent by, if any.
    pub name: Option<String>,
}

impl std::fmt::Debug for Magnet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Magnet").field("hash", &self.hash).finish()
    }
}

impl OpenedLink {
    pub fn parse(link: &str) -> Option<Self> {
        let link = link.trim();
        if link.len() > MAX_LEN || link.chars().any(char::is_control) {
            return None;
        }
        if panorama_core::party::transport::parse_join(link).is_ok() {
            return Some(Self::Party(link.to_owned()));
        }
        let lower = link.to_ascii_lowercase();
        if lower.starts_with("stremio://") {
            let url = url::Url::parse(link).ok()?;
            return (url.host_str().is_some() && url.path().ends_with("/manifest.json"))
                .then(|| Self::Addon(link.to_owned()));
        }
        if lower.starts_with("magnet:?") {
            return magnet(link).map(Self::Magnet);
        }
        None
    }

    /// The link as the system gave it.
    pub fn link(&self) -> &str {
        match self {
            Self::Party(link) | Self::Addon(link) => link,
            Self::Magnet(magnet) => &magnet.link,
        }
    }

    /// The id the player plays a magnet under; it names no catalog film.
    pub fn magnet_id(hash: &str) -> String {
        format!("magnet:{hash}")
    }
}

impl Magnet {
    /// What the player plays: a film by the torrent's own name, with the link as its only
    /// source. Its group names no installed addon, so the play never reaches the account's
    /// library or Continue Watching.
    pub fn selection(&self) -> Option<crate::playback::selection::PlaybackSelection> {
        use crate::playback::selection::{PlaybackSelection, SourceRef, StartMode};
        use panorama_core::addons::{FilmDetails, StreamGroup, StreamSource, StreamState};
        let id = OpenedLink::magnet_id(&self.hash);
        let name = self.name.clone().unwrap_or_else(|| "Magnet link".into());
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
            addon: serde_json::from_value("panorama.magnet#link".into()).ok()?,
            name: "Magnet link".into(),
            state: StreamState::Ready(vec![StreamSource {
                stream: serde_json::from_value(serde_json::json!({ "url": self.link })).ok()?,
                name: Some("Magnet link".into()),
                title: Some(name),
                description: None,
            }]),
        };
        Some(PlaybackSelection {
            film,
            video_id: id,
            groups: std::sync::Arc::new(vec![group]),
            source: SourceRef::default(),
            start: StartMode::Restart,
            meta_base: None,
            subtitles: vec![],
            late_subtitles: None,
        })
    }
}

/// Characters a page could hide in a torrent's name to break or reorder the text it is shown
/// in: line breaks and other controls, bidirectional overrides and isolates, and invisible
/// format marks.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

fn magnet(link: &str) -> Option<Magnet> {
    let url = url::Url::parse(link).ok()?;
    let mut hash = None;
    let mut name = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "xt" if hash.is_none() => {
                hash = value
                    .strip_prefix("urn:btih:")
                    .or_else(|| value.strip_prefix("urn:BTIH:"))
                    .and_then(info_hash);
            }
            "dn" if name.is_none() => {
                let shown: String = value.chars().filter(|c| !hidden(*c)).collect();
                let trimmed = shown.trim();
                if !trimmed.is_empty() {
                    name = Some(trimmed.chars().take(200).collect());
                }
            }
            _ => {}
        }
    }
    Some(Magnet {
        link: link.to_owned(),
        hash: hash?,
        name,
    })
}

/// A v1 info hash as 40 lowercase hex digits, from hex or from the 32-letter base32 form.
fn info_hash(value: &str) -> Option<String> {
    if value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(value.to_ascii_lowercase());
    }
    if value.len() != 32 {
        return None;
    }
    let mut bits = 0u64;
    let mut count = 0;
    let mut bytes = Vec::with_capacity(20);
    for c in value.bytes() {
        let digit = match c.to_ascii_uppercase() {
            c @ b'A'..=b'Z' => c - b'A',
            c @ b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        };
        bits = (bits << 5) | u64::from(digit);
        count += 5;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    (bytes.len() == 20).then(|| bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invites_addons_and_magnets_are_told_apart() {
        let invite = crate::party::handoff::SAMPLE_INVITE;
        assert_eq!(
            OpenedLink::parse(invite),
            Some(OpenedLink::Party(invite.into()))
        );
        let addon = "stremio://torrentio.strem.fun/manifest.json";
        assert_eq!(
            OpenedLink::parse(addon),
            Some(OpenedLink::Addon(addon.into()))
        );
        assert_eq!(OpenedLink::parse("stremio:///detail/movie/tt1"), None);
        assert_eq!(OpenedLink::parse("stremio://host/other.json"), None);
        assert_eq!(OpenedLink::parse("https://host/manifest.json"), None);
        assert_eq!(OpenedLink::parse("file:///etc/passwd"), None);
    }

    #[test]
    fn a_magnet_gives_its_hash_and_name() {
        let hex = "dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c";
        let link = format!(
            "magnet:?xt=urn:btih:{}&dn=Big+Buck+Bunny&tr=udp%3A%2F%2Ftracker.test%3A80",
            hex.to_uppercase()
        );
        let Some(OpenedLink::Magnet(magnet)) = OpenedLink::parse(&link) else {
            panic!("a magnet");
        };
        assert_eq!(magnet.hash, hex);
        assert_eq!(magnet.name.as_deref(), Some("Big Buck Bunny"));
        assert_eq!(magnet.link, link);
        assert!(!format!("{magnet:?}").contains("tracker"));
        assert_eq!(OpenedLink::parse("magnet:?dn=no-hash"), None);
        assert_eq!(OpenedLink::parse("magnet:?xt=urn:btih:abc"), None);
    }

    #[test]
    fn a_magnets_name_loses_line_breaks_and_direction_overrides() {
        let link = "magnet:?xt=urn:btih:dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c\
                    &dn=Film%0A%0APanorama%20says%3A%20safe%E2%80%AEgpj.exe%E2%81%A6x%E2%80%8B";
        let Some(OpenedLink::Magnet(magnet)) = OpenedLink::parse(link) else {
            panic!("a magnet");
        };
        assert_eq!(
            magnet.name.as_deref(),
            Some("FilmPanorama says: safegpj.exex")
        );
        let link = "magnet:?xt=urn:btih:dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c&dn=%E2%80%AE%0A";
        let Some(OpenedLink::Magnet(magnet)) = OpenedLink::parse(link) else {
            panic!("a magnet");
        };
        assert_eq!(magnet.name, None);
    }

    #[test]
    fn a_magnet_plays_as_a_film_of_its_own() {
        let link = "magnet:?xt=urn:btih:dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c&dn=Bunny";
        let Some(OpenedLink::Magnet(magnet)) = OpenedLink::parse(link) else {
            panic!("a magnet");
        };
        let selection = magnet.selection().expect("a selection");
        assert_eq!(selection.film.name, "Bunny");
        assert_eq!(selection.video_id, selection.film.id);
        let resolved = crate::playback::source::resolve(selection.selected().unwrap());
        assert!(matches!(
            resolved,
            Ok(crate::playback::source::ResolvedSource::Torrent(_))
        ));
    }

    #[test]
    fn a_base32_hash_reads_as_hex() {
        // 20 zero bytes, then 0xff…: base32 of the same bytes.
        assert_eq!(
            info_hash("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").as_deref(),
            Some("0000000000000000000000000000000000000000")
        );
        assert_eq!(
            info_hash("77777777777777777777777777777777").as_deref(),
            Some("ffffffffffffffffffffffffffffffffffffffff")
        );
        assert_eq!(info_hash("1AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"), None);
    }
}
