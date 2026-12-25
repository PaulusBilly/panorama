//! Which peers can party together: a range of protocol versions, and flags for what each side
//! can do beyond the oldest of them.
//!
//! `Hello` and `Knock` keep the shape every release reads, because one that can't read them
//! drops the connection without a word. A second line, [`Support`], says the rest.
use serde::{Deserialize, Serialize};

/// The newest protocol this build speaks. Raise it with every change to the messages.
pub const PROTOCOL_VERSION: u16 = 12;
/// The oldest one it still speaks. Raise it only when a change can't be a [`Capabilities`] flag.
pub const MIN_PROTOCOL_VERSION: u16 = 11;

/// What a peer can do that the oldest supported version can't. A message only some peers read
/// goes only to those whose flag says so. Flags this build doesn't know are ignored.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Capabilities(u64);

impl Capabilities {
    pub const NONE: Self = Self(0);
    /// Asks for a fresh lent link once one runs out, or answers that with one or a refusal.
    pub const RENEW_LENT: Self = Self(1);
    /// Everything this build can do.
    pub const HERE: Self = Self(Self::RENEW_LENT.0);

    pub fn has(self, wanted: Self) -> bool {
        self.0 & wanted.0 == wanted.0
    }

    /// What both sides can do.
    pub fn shared_with(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    #[cfg(test)]
    pub(super) fn from_bits(bits: u64) -> Self {
        Self(bits)
    }
}

/// What one side speaks. Fields a later version adds are ignored, so it may grow.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Support {
    pub min_version: u16,
    pub max_version: u16,
    #[serde(default)]
    pub capabilities: Capabilities,
}

impl Support {
    pub const HERE: Self = Self {
        min_version: MIN_PROTOCOL_VERSION,
        max_version: PROTOCOL_VERSION,
        capabilities: Capabilities::HERE,
    };

    /// A peer that has named one version and nothing else.
    pub fn only(version: u16) -> Self {
        Self {
            min_version: version,
            max_version: version,
            capabilities: Capabilities::NONE,
        }
    }

    /// Whether there is a version both speak.
    pub fn meets(self, other: Self) -> bool {
        self.min_version.max(other.min_version) <= self.max_version.min(other.max_version)
    }
}
