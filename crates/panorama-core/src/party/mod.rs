//! Watch party sync, without network or UI. The host is the only authority: members send
//! requests, the host decides the party's timeline and broadcasts it, and each member corrects
//! its own player against that timeline. Sessions are sans-IO reducers driven with `now_ms`.

mod align;
mod clock;
pub mod code;
mod compatibility;
mod drift;
mod health;
mod host;
pub mod invites;
mod lending;
pub mod media;
mod member;
mod offset;
mod protocol;
mod release;
mod share;
mod sound;
pub mod transport;
mod version;

pub use align::SoundMatch;
pub use clock::ClockSync;
pub use compatibility::{Compatibility, Cut, Doubt, Evidence, Medium, ReleaseMetadata};
pub use drift::{Correction, correct};
pub use health::{SourceHealth, SourceTrouble, refill_seconds};
pub use host::{ConnId, HostInput, HostOutput, HostSession, HostSettings, Knock};
pub use lending::lendable;
pub use member::{MemberInput, MemberOutput, MemberSession};
pub use offset::TimelineOffset;
pub use protocol::{
    Action, Aside, ByeReason, Down, Gate, MemberState, MemberView, Notice, NoticeKind, PartyMedia,
    PlaybackState, Problem, ProtocolError, TrackChoice, TrackKey, Up, WireLink, decode_down,
    decode_up, encode, is_hidden_char, link_of,
};
pub use release::{PartyRelease, TorrentRef, exact, find_exact};
pub use share::{Hidden, HostLink, MAX_LINK, SharedLink, sendable};
pub use sound::{SOUND_BANDS, SoundBatch, SoundFrame, SoundPrint};
pub use version::{Capabilities, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, Support};

/// Including the host.
pub const MAX_MEMBERS: usize = 8;
/// Bytes per line on the wire.
pub const MAX_LINE: usize = 65_536;

#[cfg(test)]
mod tests;
