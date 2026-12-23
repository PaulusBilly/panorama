//! Judges a map by the lines kept out of its fit.
use super::{
    fit::{Fit, Line},
    profile::Profile,
};

/// Lines a window needs before it says anything.
const LINES: usize = 3;
/// Wrong places each window is compared with, this far away and this far apart, both ways.
const WRONG_FROM: f64 = 1.5;
const WRONG_STEP: f64 = 0.7;
const WRONG: usize = 30;
/// How many of those sixty may do as well before the window stops being evidence: a window agrees
/// with a wrong map about one time in twenty.
const AS_GOOD: usize = 3;
/// Lines in a row, about two minutes, that must match at least a little.
const STRETCH: usize = 24;
/// The same for the first and last lines, where a cut leaves only a short stretch.
const EDGE: usize = 12;
/// How much of the average match a stretch may drop to.
const LOST: f64 = 0.2;
/// How far, and how finely, another offset is looked for.
const RIVAL_REACH: f64 = 300.0;
const RIVAL_STEP: f64 = 0.2;

/// What the held-out lines say about a map.
#[derive(Clone, Debug, Default)]
pub(super) struct Judged {
    /// The held-out lines' score.
    pub(super) score: f64,
    /// Whether each window with enough lines agrees, in order.
    pub(super) windows: Vec<bool>,
    /// The film's first and last held-out line that could be compared.
    pub(super) from: f64,
    pub(super) until: f64,
    /// How many times the next best offset's score this one has.
    pub(super) margin: f64,
    /// Whether some stretch of the film doesn't match at all.
    pub(super) lost: bool,
}

impl Judged {
    pub(super) fn agreeing(&self) -> usize {
        self.windows.iter().filter(|&&agrees| agrees).count()
    }
}

/// The held-out lines' score, the only number maps are compared by.
pub(super) fn score(profile: &Profile, lines: &[Line], fit: &Fit) -> f64 {
    lines
        .iter()
        .filter(|line| line.held_out())
        .filter_map(|line| profile.score(fit.place(line.at)?))
        .sum()
}

/// `lines` may be those of one stretch of the map.
pub(super) fn judge(profile: &Profile, lines: &[Line], fit: &Fit) -> Judged {
    let placed: Vec<(usize, f64, f64)> = lines
        .iter()
        .filter_map(|line| {
            let at = fit.place(line.at)?;
            Some((line.window, at, profile.score(at)?))
        })
        .collect();
    let held: Vec<_> = placed
        .iter()
        .copied()
        .filter(|(window, ..)| window % 2 == 1)
        .collect();
    let score = held.iter().map(|(_, _, score)| score).sum();
    let moved = |lines: &[(usize, f64, f64)], by: f64| -> f64 {
        lines
            .iter()
            .filter_map(|(_, at, _)| profile.score(at + by))
            .sum()
    };

    let windows = held
        .chunk_by(|a, b| a.0 == b.0)
        .filter(|window| window.len() >= LINES)
        .map(|window| {
            let here: f64 = window.iter().map(|(_, _, score)| score).sum();
            let as_good = (0..WRONG)
                .flat_map(|i| {
                    let by = WRONG_FROM + i as f64 * WRONG_STEP;
                    [by, -by]
                })
                .filter(|by| moved(window, *by) >= here)
                .count();
            here > 0.0 && as_good <= AS_GOOD
        })
        .collect();

    let steps = ((RIVAL_REACH - WRONG_FROM) / RIVAL_STEP) as usize;
    let rival = (0..steps)
        .flat_map(|i| {
            let by = WRONG_FROM + i as f64 * RIVAL_STEP;
            [by, -by]
        })
        .map(|by| moved(&held, by))
        .fold(0.0, f64::max);

    let mean = placed.iter().map(|(_, _, score)| score).sum::<f64>() / placed.len().max(1) as f64;
    let edges = [
        &placed[..placed.len().min(EDGE)],
        &placed[placed.len().saturating_sub(EDGE)..],
    ];
    let lost = placed.windows(STRETCH).chain(edges).any(|stretch| {
        let here: f64 = stretch.iter().map(|(_, _, score)| score).sum();
        here < LOST * mean * stretch.len() as f64
    });
    Judged {
        score,
        windows,
        from: held.first().map_or(0.0, |(_, at, _)| *at),
        until: held.last().map_or(0.0, |(_, at, _)| *at),
        margin: score / rival.max(1e-6),
        lost,
    }
}
