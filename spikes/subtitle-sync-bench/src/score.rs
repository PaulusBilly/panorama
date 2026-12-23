//! What a verdict did to a viewer, against where each line belongs.
use crate::subtitle_sync::{Document, Span, Verdict};

/// Seconds a line may be out and still count as in time.
pub const IN_TIME: f64 = 0.25;
/// What hiding a line that belongs counts as, in seconds.
const HIDDEN: f64 = 10.0;
/// Lines in a row looked at together, and the fewest that say anything.
const BLOCK: usize = 20;
const FEWEST: usize = 5;

pub struct Truth {
    /// Where each line belongs in the film, in the order of the file, or `None` for one from a
    /// scene the film lacks.
    pub starts: Vec<Option<f64>>,
    /// Which stretch between cuts each is in.
    pub stretches: Vec<usize>,
    pub wrong_film: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// It was out, and now half the lines or more are in time in every part of the film.
    Repaired,
    /// It moved, neither in time nor harmed. Also a track that was in time and still is.
    Changed,
    /// Any part of the film got worse by [`IN_TIME`], or another film's subtitle was moved.
    Harmful,
    /// It said it was unsure.
    Abstained,
    /// It said the subtitle was right.
    Untouched,
}

pub struct Scored {
    pub outcome: Outcome,
    /// How far out each line that belongs somewhere ends up, in the order of the film.
    pub errors: Vec<f64>,
}

pub fn score(truth: &Truth, subtitle: &Document, verdict: &Verdict) -> Scored {
    let before = spans(subtitle);
    let after = match verdict {
        // Through the file, as a player would read it.
        Verdict::Aligned { map, .. } => {
            spans(&Document::parse(subtitle.retime(map)).expect("a valid subtitle"))
        }
        _ => before.clone(),
    };
    let outcome = match verdict {
        Verdict::Unsure(_) => Outcome::Abstained,
        Verdict::AlreadyRight => Outcome::Untouched,
        Verdict::Aligned { .. } => moved(truth, &before, &after),
    };
    Scored {
        outcome,
        errors: errors(truth, &after).into_iter().map(|(_, e)| e).collect(),
    }
}

fn spans(subtitle: &Document) -> Vec<Span> {
    subtitle.track().cues().iter().map(|cue| cue.span).collect()
}

fn errors(truth: &Truth, spans: &[Span]) -> Vec<(usize, f64)> {
    assert_eq!(truth.starts.len(), spans.len(), "every line is still there");
    truth
        .starts
        .iter()
        .zip(&truth.stretches)
        .zip(spans)
        .filter_map(|((belongs, stretch), span)| {
            let error = if span.end <= span.start {
                HIDDEN
            } else {
                (span.start.secs() - (*belongs)?).abs()
            };
            belongs.map(|_| (*stretch, error))
        })
        .collect()
}

fn moved(truth: &Truth, before: &[Span], after: &[Span]) -> Outcome {
    if truth.wrong_film {
        return Outcome::Harmful;
    }
    let blocks = |spans| -> Vec<f64> {
        errors(truth, spans)
            .chunk_by(|a, b| a.0 == b.0)
            .flat_map(|stretch| stretch.chunks(BLOCK))
            .filter(|block| block.len() >= FEWEST)
            .map(|block| percentile(&block.iter().map(|(_, e)| *e).collect::<Vec<_>>(), 0.5))
            .collect()
    };
    let (before, after) = (blocks(before), blocks(after));
    if before.iter().zip(&after).any(|(b, a)| a - b >= IN_TIME) {
        Outcome::Harmful
    } else if before.iter().any(|b| *b >= IN_TIME) && after.iter().all(|a| *a < IN_TIME) {
        Outcome::Repaired
    } else {
        Outcome::Changed
    }
}

pub fn percentile(values: &[f64], at: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    match sorted.len() {
        0 => f64::NAN,
        len => sorted[((len - 1) as f64 * at).round() as usize],
    }
}
