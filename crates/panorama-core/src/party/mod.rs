//! Watch party sync, without network or UI. The host is the only authority: members send
//! requests, the host decides the party's timeline and broadcasts it, and each member corrects
//! its own player against that timeline. Sessions are sans-IO reducers driven with `now_ms`.

mod align;
mod clock;
pub mod code;
mod compatibility;
mod drift;
mod host;
pub mod invites;
mod member;
mod offset;
mod protocol;
mod release;
mod sound;
pub mod transport;

pub use align::SoundMatch;
pub use clock::ClockSync;
pub use compatibility::{Compatibility, Cut, Doubt, Evidence, Medium, ReleaseMetadata};
pub use drift::{Correction, correct};
pub use host::{ConnId, HostInput, HostOutput, HostSession, HostSettings, Knock};
pub use member::{MemberInput, MemberOutput, MemberSession};
pub use offset::TimelineOffset;
pub use protocol::{
    Action, ByeReason, Down, Gate, MemberState, MemberView, Notice, NoticeKind, PartyMedia,
    PlaybackState, Problem, ProtocolError, TrackChoice, TrackKey, Up, decode_down, decode_up,
    encode, is_hidden_char,
};
pub use release::{PartyRelease, TorrentRef, find_exact};
pub use sound::{SOUND_BANDS, SoundBatch, SoundFrame, SoundPrint};

pub const PROTOCOL_VERSION: u16 = 8;
/// Including the host.
pub const MAX_MEMBERS: usize = 8;
/// Bytes per line on the wire.
pub const MAX_LINE: usize = 65_536;

#[cfg(test)]
mod tests;
