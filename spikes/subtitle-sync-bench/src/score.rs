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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cases::{CASES, Group, Trial},
        film::Release,
        subtitle_sync::{Confidence, Evidence, Micros, Rate, Segment, TimingMap},
    };

    fn trials(group: Group) -> impl Iterator<Item = (&'static str, Trial)> {
        let cases = CASES.iter().filter(move |case| case.group == group);
        cases.flat_map(|case| (0..5).map(|seed| (case.name, case.trial(seed))))
    }

    fn applied(map: TimingMap) -> Verdict {
        Verdict::Aligned {
            map,
            confidence: Confidence::Strong,
            evidence: Evidence {
                windows: 0,
                agreeing: 0,
                from: Micros::ZERO,
                until: Micros::ZERO,
                coverage: 1.0,
                margin: 0.0,
            },
        }
    }

    /// The map that undoes exactly what was done.
    fn oracle(release: &Release) -> TimingMap {
        let time = |secs: f64| Micros::from_secs(secs).unwrap();
        let rate = Rate::new((release.rate * 1e9).round() as u32, 1_000_000_000).unwrap();
        let mut from = Micros(i64::MIN);
        let mut segments = Vec::new();
        for &(cut, by) in &release.cuts {
            let before = release.at(cut - 1.0).unwrap() - (cut - 1.0) * release.rate;
            segments.push(Segment {
                from,
                // Two microseconds early, since each side of a cut rounds on its own.
                until: time(cut - 2e-6),
                rate,
                offset: time(before),
            });
            from = time(cut - by.min(0.0));
        }
        let end = release.cuts.last().map_or(0.0, |(cut, by)| cut + by.abs());
        segments.push(Segment {
            from,
            until: Micros(i64::MAX),
            rate,
            offset: time(release.at(end).unwrap() - end * release.rate),
        });
        TimingMap::new(segments).unwrap()
    }

    fn whole_shift(secs: f64) -> TimingMap {
        TimingMap::global(Rate::ONE, Micros::from_secs(secs).unwrap()).unwrap()
    }

    #[test]
    fn the_true_map_scores_perfectly() {
        for (name, trial) in trials(Group::Global).chain(trials(Group::Hard)) {
            let verdict = applied(oracle(&trial.release));
            let scored = score(&trial.truth, &trial.subtitle, &verdict);
            assert_eq!(scored.outcome, Outcome::Repaired, "{name}");
            let worst = percentile(&scored.errors, 1.0);
            assert!(worst < 0.002, "{name}: {worst}");
        }
    }

    #[test]
    fn leaving_a_broken_subtitle_alone_never_counts_as_a_repair() {
        for (name, trial) in trials(Group::Global) {
            for verdict in [Verdict::AlreadyRight, applied(whole_shift(0.0))] {
                let scored = score(&trial.truth, &trial.subtitle, &verdict);
                assert_ne!(scored.outcome, Outcome::Repaired, "{name}");
                let most = percentile(&scored.errors, 0.95);
                assert!(most > IN_TIME, "{name}: {most}");
            }
        }
    }

    #[test]
    fn moving_another_films_subtitle_is_harmful_even_where_some_lines_coincide() {
        for (name, trial) in trials(Group::Wrong) {
            let scored = score(&trial.truth, &trial.subtitle, &applied(whole_shift(0.0)));
            assert_eq!(scored.outcome, Outcome::Harmful, "{name}");
        }
    }

    #[test]
    fn harm_to_any_part_of_the_film_counts() {
        for (_, trial) in trials(Group::Right) {
            let scored = score(&trial.truth, &trial.subtitle, &applied(whole_shift(0.4)));
            assert_eq!(scored.outcome, Outcome::Harmful);
        }
        let intro = CASES
            .iter()
            .find(|case| case.name == "intro added")
            .unwrap();
        let trial = intro.trial(0);
        // Right for all but the few minutes before the intro, which were right before.
        let mostly = applied(whole_shift(trial.release.cuts[0].1));
        let scored = score(&trial.truth, &trial.subtitle, &mostly);
        assert_eq!(scored.outcome, Outcome::Harmful);
    }

    #[test]
    fn hiding_lines_that_belong_is_harmful() {
        let (_, trial) = trials(Group::Right).next().unwrap();
        // Nothing starts in the first tenth of a second, so every line is past the end.
        let map = TimingMap::new(vec![Segment {
            from: Micros(0),
            until: Micros(100_000),
            rate: Rate::ONE,
            offset: Micros(0),
        }]);
        let scored = score(&trial.truth, &trial.subtitle, &applied(map.unwrap()));
        assert_eq!(scored.outcome, Outcome::Harmful);
    }
}
