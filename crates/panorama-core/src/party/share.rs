//! The host's own link to what plays, shared with the friends who could make it themselves and,
//! when the host lends it, with everyone. A debrid link plays on the account that made it, so
//! it goes only where the host meant it to.
//!
//! Each side proves it holds the same addon link with a keyed hash under the party secret: the
//! host offers one, a friend who holds that addon answers with another, and neither link
//! crosses the wire until the host has checked the answer.
use std::fmt;

use hmac::{Hmac, Mac};
use sha2::Sha256;
use url::Url;

use super::transport::PartySecret;

/// Longest link that crosses the wire. Addon links carry their whole configuration.
pub const MAX_LINK: usize = 8192;
/// Hex digits in an offer or a claim.
pub(super) const PROOF_HEX: usize = 64;

const OFFER: &[u8] = b"panorama/party/offer\0";
const CLAIM: &[u8] = b"panorama/party/claim\0";

/// The host's source: what its player opens, and the addon that gave it.
#[derive(Clone, PartialEq, Eq)]
pub struct HostLink {
    url: Url,
    addon: Url,
}

impl HostLink {
    /// `None` unless `url` is a link a friend may be handed: HTTPS and short enough to send.
    pub fn new(url: Url, addon: Url) -> Option<Self> {
        sendable(&url).then_some(Self { url, addon })
    }

    pub(super) fn url(&self) -> &Url {
        &self.url
    }

    pub(super) fn addon(&self) -> &Url {
        &self.addon
    }
}

impl fmt::Debug for HostLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HostLink(..)")
    }
}

/// The host's link as a friend holds it.
#[derive(Clone, PartialEq, Eq)]
pub struct SharedLink {
    pub url: Url,
    /// Lent: it plays on the host's account, so the friend tries their own first.
    pub borrowed: bool,
}

impl fmt::Debug for SharedLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedLink")
            .field("borrowed", &self.borrowed)
            .finish_non_exhaustive()
    }
}

/// Whether `url` may be played from a friend's machine: HTTPS with a host, short enough to send.
pub fn sendable(url: &Url) -> bool {
    url.scheme() == "https" && url.host_str().is_some() && url.as_str().len() <= MAX_LINK
}

/// The host's offer for the addon behind its source.
pub(super) fn offer(secret: &PartySecret, addon: &Url) -> String {
    hex(&mac(secret, OFFER, addon).finalize().into_bytes())
}

/// The friend's answer for `addon`, when `addon` is the one offered.
pub(super) fn claim(secret: &PartySecret, offered: &str, addon: &Url) -> Option<String> {
    let offer = bytes(offered)?;
    mac(secret, OFFER, addon).verify_slice(&offer).ok()?;
    Some(hex(&mac(secret, CLAIM, addon).finalize().into_bytes()))
}

/// Whether `proof` answers the offer for `addon`. Compared in constant time.
pub(super) fn claims(secret: &PartySecret, proof: &str, addon: &Url) -> bool {
    bytes(proof).is_some_and(|proof| mac(secret, CLAIM, addon).verify_slice(&proof).is_ok())
}

/// Whether `link` comes from the same site as `addon`: a friend's own link never leaves it.
pub(super) fn same_site(link: &Url, addon: &Url) -> bool {
    link.scheme() == addon.scheme()
        && link.host_str() == addon.host_str()
        && link.port_or_known_default() == addon.port_or_known_default()
}

/// Something that may carry a secret, kept out of every printout.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Hidden<T>(pub T);

impl<T> fmt::Debug for Hidden<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("..")
    }
}

pub(super) fn is_proof(text: &str) -> bool {
    bytes(text).is_some()
}

fn mac(secret: &PartySecret, label: &[u8], addon: &Url) -> Hmac<Sha256> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.bytes()).expect("HMAC takes a key of any length");
    mac.update(label);
    mac.update(addon.as_str().as_bytes());
    mac
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn bytes(hex: &str) -> Option<[u8; PROOF_HEX / 2]> {
    let digits: &[u8; PROOF_HEX] = hex.as_bytes().try_into().ok()?;
    let mut bytes = [0u8; PROOF_HEX / 2];
    for (byte, [high, low]) in bytes.iter_mut().zip(digits.as_chunks::<2>().0) {
        *byte = (nibble(*high)? << 4) | nibble(*low)?;
    }
    Some(bytes)
}

fn nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn only_the_addon_offered_answers_and_the_answer_checks() {
        let secret = PartySecret::from_hex("00112233445566778899aabbccddeeff").unwrap();
        let addon = url("https://aiostreams.example/stremio/abc/manifest.json");
        let other = url("https://aiostreams.example/stremio/xyz/manifest.json");
        let offered = offer(&secret, &addon);
        assert_eq!(offered.len(), PROOF_HEX);
        assert!(claim(&secret, &offered, &other).is_none());
        let proof = claim(&secret, &offered, &addon).unwrap();
        assert!(claims(&secret, &proof, &addon));
        assert!(!claims(&secret, &proof, &other));
        // The offer itself is no answer, so echoing it back proves nothing.
        assert!(!claims(&secret, &offered, &addon));
        let stranger = PartySecret::from_hex("ffeeddccbbaa99887766554433221100").unwrap();
        assert!(claim(&stranger, &offered, &addon).is_none());
    }

    #[test]
    fn only_https_links_are_shared_and_nothing_shows_them() {
        let addon = url("https://addon.example/manifest.json");
        assert!(HostLink::new(url("http://cdn.example/film.mkv"), addon.clone()).is_none());
        let long = format!("https://cdn.example/{}", "a".repeat(MAX_LINK));
        assert!(HostLink::new(url(&long), addon.clone()).is_none());
        let link = HostLink::new(url("https://cdn.example/secret-token/film.mkv"), addon).unwrap();
        assert!(!format!("{link:?}").contains("secret"));
        let shared = SharedLink {
            url: url("https://cdn.example/secret-token/film.mkv"),
            borrowed: true,
        };
        assert!(!format!("{shared:?}").contains("secret"));
    }

    #[test]
    fn a_friends_own_link_stays_on_its_addons_site() {
        let addon = url("https://aiostreams.example/stremio/abc/manifest.json");
        assert!(same_site(
            &url("https://aiostreams.example/api/v1/debrid/playback/x"),
            &addon
        ));
        assert!(!same_site(&url("https://evil.example/x"), &addon));
        assert!(!same_site(
            &url("https://aiostreams.example:8443/x"),
            &addon
        ));
    }
}
