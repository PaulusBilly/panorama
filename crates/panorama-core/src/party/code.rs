//! Short room codes such as `K7MP-4XQR`. A code only finds the host: whoever uses one still
//! waits for the host to let them in, and the party secret never travels with it.
use std::fmt;

/// Crockford base32: no I, L, O or U, so a code read aloud or typed from a screenshot survives.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LEN: usize = 8;
/// Where short links point. The page there only offers to open Panorama.
pub const SHORT_HOST: &str = "panorama.pbilly.dev";
const DEEP_LINK: &str = "panorama://join/";

/// Eight characters, stored uppercase without the hyphen.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct RoomCode([u8; LEN]);

impl RoomCode {
    /// A bare code in any case, with or without its hyphen and surrounding spaces. Takes I and L
    /// for 1 and O for 0, as people misread them.
    pub fn parse(input: &str) -> Option<Self> {
        let mut code = [0u8; LEN];
        let mut len = 0;
        for c in input.trim().bytes() {
            if c == b'-' || c == b' ' {
                continue;
            }
            let c = match c.to_ascii_uppercase() {
                b'I' | b'L' => b'1',
                b'O' => b'0',
                c => c,
            };
            if !ALPHABET.contains(&c) || len == LEN {
                return None;
            }
            code[len] = c;
            len += 1;
        }
        (len == LEN).then_some(Self(code))
    }

    /// A code, its short link with or without `https://`, or the link the join page opens the
    /// app with.
    pub fn from_link(input: &str) -> Option<Self> {
        let input = input.trim();
        if let Some(code) = input.strip_prefix(DEEP_LINK) {
            return Self::parse(code.strip_suffix('/').unwrap_or(code));
        }
        let scheme = ["https://", "http://"].into_iter().find(|scheme| {
            input
                .get(..scheme.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
        });
        let rest = scheme.map_or(input, |scheme| &input[scheme.len()..]);
        if let Some((host, path)) = rest.split_once('/') {
            if !host.eq_ignore_ascii_case(SHORT_HOST) {
                return None;
            }
            let path = path.strip_suffix('/').unwrap_or(path);
            return (!path.contains(['/', '?', '#'])).then(|| Self::parse(path))?;
        }
        if rest.len() != input.len() {
            return None;
        }
        Self::parse(input)
    }

    /// `K7MP4XQR`, as the invite service and the wire carry it.
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).expect("codes are ASCII")
    }

    /// `K7MP-4XQR`, as people read it.
    pub fn display(&self) -> String {
        let (a, b) = self.as_str().split_at(LEN / 2);
        format!("{a}-{b}")
    }

    pub fn short_link(&self) -> String {
        format!("https://{SHORT_HOST}/{}", self.as_str())
    }

    pub fn deep_link(&self) -> String {
        format!("{DEEP_LINK}{}", self.as_str())
    }
}

impl fmt::Debug for RoomCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RoomCode(..)")
    }
}

impl serde::Serialize for RoomCode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for RoomCode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        // The wire carries the canonical form only.
        Self::parse(&text)
            .filter(|code| code.as_str() == text)
            .ok_or_else(|| serde::de::Error::custom("not a room code"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_reads_in_any_case_with_or_without_its_hyphen() {
        for input in ["K7MP-4XQR", "k7mp4xqr", " k7mp-4XQR ", "K7MP 4XQR"] {
            assert_eq!(RoomCode::parse(input).unwrap().as_str(), "K7MP4XQR");
        }
    }

    #[test]
    fn misread_letters_become_the_digits_they_look_like() {
        assert_eq!(RoomCode::parse("IL0O-ABCD").unwrap().as_str(), "1100ABCD");
        assert_eq!(RoomCode::parse("iLoO-abcd").unwrap().as_str(), "1100ABCD");
    }

    #[test]
    fn wrong_lengths_and_letters_are_not_codes() {
        for input in [
            "",
            "K7MP-4XQ",
            "K7MP-4XQRS",
            "K7MP-4XQU",
            "K7MP_4XQR",
            "K7MP-4XQ!",
            "ＫＭＰ",
        ] {
            assert!(RoomCode::parse(input).is_none(), "{input}");
        }
    }

    #[test]
    fn short_links_and_the_app_link_carry_a_code() {
        for input in [
            "https://panorama.pbilly.dev/K7MP4XQR",
            "https://panorama.pbilly.dev/k7mp-4xqr/",
            "panorama.pbilly.dev/K7MP4XQR",
            "HTTPS://Panorama.PBilly.dev/K7MP4XQR",
            "panorama://join/K7MP4XQR",
            "K7MP-4XQR",
        ] {
            assert_eq!(
                RoomCode::from_link(input).map(|code| code.display()),
                Some("K7MP-4XQR".into()),
                "{input}"
            );
        }
    }

    #[test]
    fn lookalike_hosts_and_extra_parts_are_refused() {
        for input in [
            "https://panorama.pbilly.dev.evil.example/K7MP4XQR",
            "https://evil.example/K7MP4XQR",
            "https://panorama.pbilly.dev@evil.example/K7MP4XQR",
            "https://panorama.pbilly.dev/K7MP4XQR?x=1",
            "https://panorama.pbilly.dev/K7MP4XQR#x",
            "https://panorama.pbilly.dev/join/K7MP4XQR",
            "https://K7MP4XQR",
            "ftp://panorama.pbilly.dev/K7MP4XQR",
        ] {
            assert!(RoomCode::from_link(input).is_none(), "{input}");
        }
    }

    #[test]
    fn the_wire_takes_only_the_canonical_form() {
        let code: RoomCode = serde_json::from_str("\"K7MP4XQR\"").unwrap();
        assert_eq!(serde_json::to_string(&code).unwrap(), "\"K7MP4XQR\"");
        assert!(serde_json::from_str::<RoomCode>("\"k7mp-4xqr\"").is_err());
    }

    #[test]
    fn links_name_the_code() {
        let code = RoomCode::parse("K7MP4XQR").unwrap();
        assert_eq!(code.short_link(), "https://panorama.pbilly.dev/K7MP4XQR");
        assert_eq!(code.deep_link(), "panorama://join/K7MP4XQR");
        assert_eq!(format!("{code:?}"), "RoomCode(..)");
    }
}
