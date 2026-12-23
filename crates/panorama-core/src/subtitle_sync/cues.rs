//! When each line of a subtitle shows, without its text.
use super::{MAX_CUES, MAX_TIME, Micros, Refusal};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Span {
    pub start: Micros,
    pub end: Micros,
}

/// What a cue's text is, as far as timing cares.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CueKind {
    #[default]
    Dialogue,
    /// Only a sound or a song, such as `[door slams]` or `♪`. Translations often leave these
    /// out, so they are no evidence.
    Sound,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cue {
    pub span: Span,
    pub kind: CueKind,
}

/// Cues in order of their start, within bounds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CueTrack {
    cues: Vec<Cue>,
}

impl CueTrack {
    pub fn new(mut cues: Vec<Cue>) -> Result<Self, Refusal> {
        if cues.is_empty() {
            return Err(Refusal::NoCues);
        }
        if cues.len() > MAX_CUES {
            return Err(Refusal::TooManyCues);
        }
        if cues.iter().any(|cue| {
            cue.span.start < Micros::ZERO
                || cue.span.end > MAX_TIME
                || cue.span.end < cue.span.start
        }) {
            return Err(Refusal::TimeRange);
        }
        cues.sort_by_key(|cue| (cue.span.start, cue.span.end));
        Ok(Self { cues })
    }

    pub fn cues(&self) -> &[Cue] {
        &self.cues
    }

    /// When each line of dialogue starts, in seconds.
    pub(super) fn line_starts(&self) -> Vec<f64> {
        self.cues
            .iter()
            .filter(|cue| cue.kind == CueKind::Dialogue)
            .map(|cue| cue.span.start.secs())
            .collect()
    }
}
