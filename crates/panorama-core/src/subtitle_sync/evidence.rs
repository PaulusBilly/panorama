//! Judges a map by the lines kept out of its fit.
use super::{
    fit::{Fit, Line, OFFSETS, REACH},
    profile::{COARSE, Profile},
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
/// Lines in a row, about two minutes, that match less than a little: a song or a scene timed
/// loosely, or the far side of a cut.
const STRETCH: usize = 24;
/// The same for the first and last lines, where a cut leaves only a short stretch.
const EDGE: usize = 12;
/// How much of the average match counts as a little.
const LOST: f64 = 0.2;
/// Lines in a row that may match so badly. An opening song has about thirty.
const MOST_LOST: usize = 48;
/// How well another offset must match such a stretch to show there was a cut: this much of the
/// average, and this many spreads of what chance alone gives as many lines.
const ELSEWHERE: f64 = 0.5;
const BEYOND_CHANCE: f64 = 5.0;

/// What the held-out lines say about a map.
#[derive(Clone, Debug, Default)]
pub(super) struct Judged {
    /// Whether each window with enough lines agrees, in order.
    pub(super) windows: Vec<bool>,
    /// The film's first and last held-out line that could be compared.
    pub(super) from: f64,
    pub(super) until: f64,
    /// How many times the next best offset's score this one has.
    pub(super) margin: f64,
    /// Whether some stretch of the film belongs at another offset, or goes on too long without
    /// matching at this one.
    pub(super) lost: bool,
    /// The share of the lines the map places that could be compared.
    pub(super) covered: f64,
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
        .filter(|line| line.held_out)
        .filter_map(|line| profile.score(fit.place(line.at)?))
        .sum()
}

/// `lines` may be those of one stretch of the map.
pub(super) fn judge(profile: &Profile, lines: &[Line], fit: &Fit) -> Judged {
    judge_by(profile, lines, |line| (fit, line.held_out))
}

/// Judges two maps, each fitted to the lines the other wasn't, by all of them: `fit` by the
/// lines held out and `other` by the rest.
pub(super) fn judge_both(profile: &Profile, lines: &[Line], fit: &Fit, other: &Fit) -> Judged {
    judge_by(profile, lines, |line| {
        (if line.held_out { fit } else { other }, true)
    })
}

/// A line where a map puts it, and how well it fits there.
#[derive(Clone, Copy)]
struct Placed {
    window: usize,
    at: f64,
    score: f64,
    held_out: bool,
}

/// `with` says which map places a line, and whether the line may speak for it.
fn judge_by<'a>(
    profile: &Profile,
    lines: &[Line],
    with: impl Fn(&Line) -> (&'a Fit, bool),
) -> Judged {
    let mut count = 0_u32;
    let placed: Vec<Placed> = lines
        .iter()
        .filter_map(|line| {
            let (fit, held_out) = with(line);
            let at = fit.place(line.at)?;
            count += 1;
            Some(Placed {
                window: line.window,
                at,
                score: profile.score(at)?,
                held_out,
            })
        })
        .collect();
    let held: Vec<Placed> = placed
        .iter()
        .copied()
        .filter(|line| line.held_out)
        .collect();

    let windows = held
        .chunk_by(|a, b| a.window == b.window)
        .filter(|window| window.len() >= LINES)
        .map(|window| {
            let here = total(window);
            let as_good = (0..WRONG)
                .flat_map(|i| {
                    let by = WRONG_FROM + i as f64 * WRONG_STEP;
                    [by, -by]
                })
                .filter(|by| moved(profile, window, *by) >= here)
                .count();
            here > 0.0 && as_good <= AS_GOOD
        })
        .collect();

    Judged {
        windows,
        from: held.first().map_or(0.0, |line| line.at),
        until: held.last().map_or(0.0, |line| line.at),
        margin: total(&held) / rival(profile, &held).max(1e-6),
        lost: lost(profile, &placed),
        covered: placed.len() as f64 / f64::from(count.max(1)),
    }
}

fn total(lines: &[Placed]) -> f64 {
    lines.iter().map(|line| line.score).sum()
}

/// The score of `lines` if they all started `by` later.
fn moved(profile: &Profile, lines: &[Placed], by: f64) -> f64 {
    lines
        .iter()
        .filter_map(|line| profile.score(line.at + by))
        .sum()
}

/// The best score of `lines` at any offset but this one, as far as the search looks. Its steps
/// are fine enough: a line lands at most 0.1 s from where it would fit another offset best.
fn rival(profile: &Profile, lines: &[Placed]) -> f64 {
    let mut scores = vec![0.0f32; OFFSETS];
    for line in lines {
        profile.add(line.at - REACH, &mut scores);
    }
    let here = OFFSETS / 2;
    let near = (WRONG_FROM / COARSE).round() as usize;
    let best = scores[..=here - near]
        .iter()
        .chain(&scores[here + near..])
        .fold(0.0, |best: f32, &score| best.max(score));
    f64::from(best)
}

/// Whether a stretch that hardly matches says the map is wrong there. One that matches nowhere
/// else either, such as the words of an opening song, says nothing unless it goes on and on.
fn lost(profile: &Profile, placed: &[Placed]) -> bool {
    let mean = total(placed) / placed.len().max(1) as f64;
    let faint = |stretch: &[Placed]| total(stretch) < LOST * mean * stretch.len() as f64;
    let elsewhere = |stretch: &[Placed]| {
        let len = stretch.len() as f64;
        let clear = (ELSEWHERE * mean * len).max(BEYOND_CHANCE * profile.spread * len.sqrt());
        rival(profile, stretch) > clear
    };
    // Lines in some faint stretch, as the runs they make up.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (from, stretch) in placed.windows(STRETCH).enumerate() {
        if !faint(stretch) {
            continue;
        }
        match runs.last_mut() {
            Some((_, until)) if from <= *until => *until = from + STRETCH,
            _ => runs.push((from, from + STRETCH)),
        }
    }
    if runs.iter().any(|(from, until)| until - from > MOST_LOST) {
        return true;
    }
    let edges = [
        &placed[..placed.len().min(EDGE)],
        &placed[placed.len().saturating_sub(EDGE)..],
    ];
    let within = runs.iter().flat_map(|&(from, until)| {
        // The last one ends with the run, which may be where the film does.
        (from..until - STRETCH)
            .step_by(EDGE)
            .chain([until - STRETCH])
            .map(|at| &placed[at..at + STRETCH])
    });
    edges
        .into_iter()
        .filter(|edge| faint(edge))
        .chain(within)
        .any(elsewhere)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same search with every line exactly where the offset puts it.
    fn exactly(profile: &Profile, lines: &[Placed]) -> f64 {
        (0..29_850)
            .flat_map(|i| {
                let by = WRONG_FROM + f64::from(i) * 0.01;
                [by, -by]
            })
            .map(|by| moved(profile, lines, by))
            .fold(0.0, f64::max)
    }

    #[test]
    fn a_rival_offset_scores_as_well_on_the_coarse_grid() {
        let mut state = 5_u64;
        let mut at = 60.0;
        let film: Vec<f64> = (0..120)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                at += 0.8 + 6.2 * (state >> 40) as f64 / (1_u64 << 24) as f64;
                at
            })
            .collect();
        let profile = Profile::of_lines(&film);
        for by in [20.0, -20.03, 1.75, 150.05] {
            let lines: Vec<Placed> = film
                .iter()
                .map(|start| start - by)
                .filter(|at| *at >= 0.0)
                .map(|at| Placed {
                    window: 0,
                    at,
                    score: profile.score(at).unwrap_or(0.0),
                    held_out: true,
                })
                .collect();
            let (coarse, exact) = (rival(&profile, &lines), exactly(&profile, &lines));
            assert!(
                (0.8 * exact..1.05 * exact).contains(&coarse),
                "{by}: {coarse} for {exact}"
            );
        }
    }
}
