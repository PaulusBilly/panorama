//! Repairs the timing of a downloaded subtitle that runs late, early or drifts, against cues or
//! speech whose timing is known to be right. A wrong repair is worse than none, so it says it is
//! unsure rather than guess. Nothing here reads files, the network or a clock.
//!
//! A [`Document`] keeps the subtitle's own bytes, [`align`] and [`align_speech`] find a
//! [`TimingMap`], and [`Document::retime`] writes a copy with only the timestamps changed. The
//! map always applies to the times as written, so applying one twice can't add up, and it never
//! includes the viewer's own subtitle delay.
mod align;
mod cues;
mod document;
pub mod embedded;
mod evidence;
mod fit;
mod language;
mod map;
mod memory;
mod profile;
mod speech;
#[cfg(test)]
mod tests;

pub use align::{Confidence, Evidence, Reason, Verdict, align, align_speech};
pub use cues::{Cue, CueKind, CueTrack, Span};
pub use document::Document;
pub use language::language;
pub use map::{MapError, Micros, Rate, Segment, TimingMap};
pub use memory::{ALGO_VERSION, Fingerprint, RepairKey, Repairs};
pub use speech::{ActivityError, SpeechActivity};

/// Largest subtitle file read. A long film's is about 200 KB.
pub const MAX_BYTES: usize = 4 * 1024 * 1024;
/// Most cues in one track. A long film has about 2,500.
pub const MAX_CUES: usize = 20_000;
/// Longest line, in bytes.
pub const MAX_LINE: usize = 16 * 1024;
/// Latest time in a track, and the furthest a map may move one.
pub const MAX_TIME: Micros = Micros(12 * 3_600 * 1_000_000);

/// Why a subtitle or a track can't be used. Its timing stays as it is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// SubStation Alpha: its karaoke and moves carry times of their own.
    Ass,
    /// A WebVTT file whose times count from somewhere in a stream.
    TimestampMap,
    /// WebVTT text with times inside a cue.
    TimesInText,
    /// Not in an encoding that keeps ASCII as it is, such as UTF-16 that doesn't say so.
    Encoding,
    /// The first of too many timing lines that can't be read.
    Malformed {
        line: usize,
    },
    LongLine {
        line: usize,
    },
    NoCues,
    TooLarge,
    TooManyCues,
    /// Too many times below zero or past [`MAX_TIME`].
    TimeRange,
}
