//! What crosses the wire to share a file: JSON on the party's connection, and a fixed header on
//! each media stream.
use std::{
    fmt,
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::{MediaNetwork, PIECE_BYTES, PIECES, chunks};
use crate::{media::fetch::MediaSource, party::MAX_MEMBERS};

/// Addresses one person may offer over the party. Each is dialled, so this also bounds what they
/// can make the others send packets to that way. Once connected, a changed client can offer a few
/// more ([`super::links`]).
pub(super) const MAX_ADDRS: usize = 6;
/// Chunks one digest request covers.
pub(super) const DIGESTS: u64 = 8;
/// More than any film, and exact as a JSON number.
pub(super) const MAX_SIZE: u64 = 1 << 42;

/// One run of sharing one file. Sharing the same file again, or any other, is a new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Generation(u64);

impl Generation {
    pub(super) fn new() -> Option<Self> {
        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes).ok()?;
        Some(Self(u64::from_le_bytes(bytes)))
    }

    pub(super) fn to_be_bytes(self) -> [u8; 8] {
        self.0.to_be_bytes()
    }
}

impl fmt::Display for Generation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

/// What a guest needs to know about the file before agreeing to stream it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedInfo {
    pub generation: Generation,
    pub size: u64,
}

impl SharedInfo {
    /// What a player opens for the file. `.invalid` never resolves, so handed to anything but
    /// [`super::PartyFetch`] by mistake it goes nowhere.
    pub fn source(&self) -> MediaSource {
        MediaSource::new(&format!("https://{}.party.invalid/file", self.generation))
            .expect("a fixed address")
    }

    pub(in crate::party) fn fits(&self) -> bool {
        (1..=MAX_SIZE).contains(&self.size)
    }
}

/// Where one person's media connection can be reached: a key made for this file and direct
/// addresses, never a relay.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub id: EndpointId,
    pub addrs: Vec<SocketAddr>,
}

impl fmt::Debug for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Route({} addresses)", self.addrs.len())
    }
}

impl Route {
    fn fits(&self) -> bool {
        self.addrs.len() <= MAX_ADDRS
    }

    /// The addresses worth dialling on `network`.
    pub(super) fn dialable(&self, network: MediaNetwork) -> impl Iterator<Item = SocketAddr> + '_ {
        self.addrs
            .iter()
            .copied()
            .filter(move |addr| usable(*addr, network))
            .take(MAX_ADDRS)
    }
}

/// Whether another person's machine could be at `addr`. An address is dialled on their word, so
/// this machine itself, groups of machines and the system's own ports are never dialled for a
/// route. What a changed client offers once connected doesn't pass through here.
pub(super) fn usable(addr: SocketAddr, network: MediaNetwork) -> bool {
    if addr.port() < 1024 {
        return false;
    }
    if network == MediaNetwork::Loopback {
        return addr.ip().is_loopback();
    }
    match addr.ip().to_canonical() {
        IpAddr::V4(ip) => {
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_broadcast()
                || ip.is_link_local())
        }
        IpAddr::V6(ip) => {
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_unicast_link_local())
        }
    }
}

/// Someone the host lets this guest exchange the file with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    pub member_id: u32,
    pub route: Route,
    /// They pass chunks on. Always so for the host.
    pub helps: bool,
}

/// The SHA-256 of one piece of a chunk.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Digest([u8; 32]);

impl Digest {
    pub(super) fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }

    /// One for each piece of `chunk`.
    pub(super) fn of_pieces(chunk: &[u8]) -> Arc<[Self]> {
        chunk.chunks(PIECE_BYTES).map(Self::of).collect()
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Digest(..)")
    }
}

impl Serialize for Digest {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!("{}", Hex(&self.0)))
    }
}

struct Hex<'a>(&'a [u8]);

impl fmt::Display for Hex<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl<'de> Deserialize<'de> for Digest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let hex = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        let bad = || serde::de::Error::custom("not a digest");
        if hex.len() != 64 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(bad());
        }
        let mut bytes = [0; 32];
        for (at, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[at * 2..at * 2 + 2], 16).map_err(|_| bad())?;
        }
        Ok(Self(bytes))
    }
}

/// Guest to host, inside [`crate::party::Up::Media`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "m", rename_all = "snake_case", deny_unknown_fields)]
pub enum MediaUp {
    /// Stream the file to me, at this address. Sent again when the address changes.
    Accept {
        generation: Generation,
        route: Route,
        /// This guest also passes chunks on.
        helps: bool,
    },
    /// Stop: this guest no longer streams the file or passes it on.
    Leave { generation: Generation },
    /// Am I still allowed to pass chunks on? The answer repeats `nonce`.
    Renew { generation: Generation, nonce: u64 },
    /// The digests of every piece of [`DIGESTS`] chunks from `first`.
    Digests { generation: Generation, first: u64 },
}

/// Host to guest, inside [`crate::party::Down::Media`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "m", rename_all = "snake_case", deny_unknown_fields)]
pub enum MediaDown {
    /// Everyone this guest may exchange the file with, the host among them. Replaces the last.
    Peers {
        generation: Generation,
        peers: Vec<Card>,
    },
    /// The answer to [`MediaUp::Renew`].
    Lease { generation: Generation, nonce: u64 },
    /// Those of whole chunks from `first`, one after another.
    Digests {
        generation: Generation,
        first: u64,
        digests: Vec<Digest>,
    },
    /// The host stopped streaming to this guest.
    Revoked { generation: Generation },
}

impl MediaUp {
    pub(in crate::party) fn fits(&self) -> bool {
        match self {
            Self::Accept { route, .. } => route.fits(),
            Self::Digests { first, .. } => *first < chunks(MAX_SIZE),
            Self::Leave { .. } | Self::Renew { .. } => true,
        }
    }
}

impl MediaDown {
    pub(in crate::party) fn fits(&self) -> bool {
        match self {
            Self::Peers { peers, .. } => {
                peers.len() <= MAX_MEMBERS && peers.iter().all(|peer| peer.route.fits())
            }
            Self::Digests { first, digests, .. } => {
                *first < chunks(MAX_SIZE) && digests.len() <= DIGESTS as usize * PIECES
            }
            Self::Lease { .. } | Self::Revoked { .. } => true,
        }
    }
}

/// What a media stream opens with: which chunk of which file, and from where on. Nothing else can
/// be asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ask {
    pub generation: Generation,
    pub index: u64,
    /// The first byte of the chunk still missing, where a piece begins.
    pub offset: u32,
    /// The player has nothing left to show without it, so it goes ahead of what is only loaded
    /// ahead.
    pub urgent: bool,
}

impl Ask {
    pub const LEN: usize = 21;

    pub fn encode(self) -> [u8; Self::LEN] {
        let mut bytes = [0; Self::LEN];
        bytes[..8].copy_from_slice(&self.generation.to_be_bytes());
        bytes[8..16].copy_from_slice(&self.index.to_be_bytes());
        bytes[16..20].copy_from_slice(&self.offset.to_be_bytes());
        bytes[20] = self.urgent.into();
        bytes
    }

    pub fn decode(bytes: [u8; Self::LEN]) -> Option<Self> {
        let (words, rest) = bytes.as_chunks::<8>();
        let (offset, rest) = rest.split_first_chunk::<4>()?;
        let offset = u32::from_be_bytes(*offset);
        let urgent = match rest {
            [0] => false,
            [1] => true,
            _ => return None,
        };
        (offset as usize)
            .is_multiple_of(PIECE_BYTES)
            .then_some(Self {
                generation: Generation(u64::from_be_bytes(words[0])),
                index: u64::from_be_bytes(words[1]),
                offset,
                urgent,
            })
    }
}

/// The first byte of an answer. The chunk follows [`Answer::Chunk`], from the byte asked for. One
/// that ends early is all there was to have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Answer {
    Chunk = 1,
    /// Not allowed, or no longer.
    Denied = 2,
    /// Sending as much as it may right now.
    Busy = 3,
    /// Can't get this chunk.
    Unavailable = 4,
}

impl Answer {
    pub fn decode(byte: u8) -> Option<Self> {
        [Self::Chunk, Self::Denied, Self::Busy, Self::Unavailable]
            .into_iter()
            .find(|answer| *answer as u8 == byte)
    }
}
