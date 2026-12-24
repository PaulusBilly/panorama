//! Finds maps worth judging, using only the lines kept for fitting.
use super::{
    Micros, Rate, Segment, TimingMap,
    profile::{COARSE, Profile},
};

/// Seconds of subtitle in a window. Every other one is kept out of the fit, to judge it by.
pub(super) const WINDOW: f64 = 30.0;
/// The furthest a subtitle is looked for, each way: a long recap or opening.
pub(super) const REACH: f64 = 300.0;
pub(super) const OFFSETS: usize = 2 * (REACH / COARSE) as usize + 1;
/// The speeds one release is made from another at: 23.976, 24 and 25 frames a second.
const SPEEDS: [Rate; 6] = [
    speed(1000, 1001),
    speed(1001, 1000),
    speed(24, 25),
    speed(25, 24),
    speed(960, 1001),
    speed(1001, 960),
];
const fn speed(num: u32, den: u32) -> Rate {
    Rate::new(num, den).expect("between a half and two")
}
/// Drift no common speed explains, in steps of 0.01% each way.
const DRIFTS: i32 = 15;
const DRIFT: f64 = 1e-4;
/// What a cut costs, in spreads of a line's score. One window matching somewhere by chance gains
/// about half of this.
const CUT: f64 = 22.0;
/// Offsets closer than this are one stretch.
const SAME: f64 = 0.3;
/// Speeds tried with cuts: those that fit best without any. Cuts leave the right one several
/// smaller peaks, so the runner-up gets a chance too.
const LIKELY: usize = 2;

/// When a line starts as written.
#[derive(Clone, Copy, Debug)]
pub(super) struct Line {
    pub(super) at: f64,
    pub(super) window: usize,
    /// Kept out of the fit, to judge it by.
    pub(super) held_out: bool,
}

impl Line {
    pub(super) fn new(at: f64) -> Self {
        let window = (at / WINDOW) as usize;
        Self {
            at,
            window,
            held_out: window % 2 == 1,
        }
    }

    /// The same line for the other half of a comparison made both ways.
    pub(super) fn swapped(self) -> Self {
        Self {
            held_out: !self.held_out,
            ..self
        }
    }
}

/// One stretch of a [`Fit`], in seconds.
#[derive(Clone, Copy, Debug)]
pub(super) struct Piece {
    pub(super) from: f64,
    pub(super) until: f64,
    pub(super) offset: f64,
}

/// A map being tried.
#[derive(Clone, Debug)]
pub(super) struct Fit {
    pub(super) rate: Rate,
    pub(super) pieces: Vec<Piece>,
}

impl Fit {
    fn whole(rate: Rate, offset: f64) -> Self {
        Self {
            rate,
            pieces: vec![Piece {
                from: f64::NEG_INFINITY,
                until: f64::INFINITY,
                offset,
            }],
        }
    }

    pub(super) fn unchanged() -> Self {
        Self::whole(Rate::ONE, 0.0)
    }

    pub(super) fn cuts(&self) -> usize {
        self.pieces.len() - 1
    }

    pub(super) fn piece(&self, at: f64) -> Option<usize> {
        let index = self.pieces.partition_point(|piece| piece.until <= at);
        (self.pieces.get(index)?.from <= at).then_some(index)
    }

    pub(super) fn place(&self, at: f64) -> Option<f64> {
        let piece = self.pieces[self.piece(at)?];
        Some(at * self.rate.as_f64() + piece.offset)
    }

    pub(super) fn map(&self) -> Option<TimingMap> {
        let edge = |at: f64, open: i64| {
            if at.is_finite() {
                Micros::from_secs(at)
            } else {
                Some(Micros(open))
            }
        };
        let segments = self
            .pieces
            .iter()
            .map(|piece| {
                Some(Segment {
                    from: edge(piece.from, i64::MIN)?,
                    until: edge(piece.until, i64::MAX)?,
                    rate: self.rate,
                    offset: Micros::from_secs(piece.offset)?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        TimingMap::new(segments).ok()
    }
}

/// Asked between pieces of work, a few milliseconds each. `None` from a search means it said stop.
pub(super) type Stop<'a> = &'a dyn Fn() -> bool;

fn sum(profile: &Profile, lines: &[Line], place: impl Fn(f64) -> f64) -> f64 {
    lines
        .iter()
        .filter_map(|line| profile.score(place(line.at)))
        .sum()
}

/// The score of all these lines at every offset, for one rate.
fn total(profile: &Profile, lines: &[Line], rate: f64) -> Vec<f32> {
    let mut scores = vec![0.0f32; OFFSETS];
    for line in lines {
        profile.add(line.at * rate - REACH, &mut scores);
    }
    scores
}

/// Each window's score at every offset, for one rate. A long film's take megabytes.
struct Curves {
    /// The middle of each window that has lines, as written.
    middles: Vec<f64>,
    scores: Vec<f32>,
}

impl Curves {
    fn new(profile: &Profile, lines: &[Line], rate: f64) -> Self {
        let mut curves = Self {
            middles: Vec::new(),
            scores: Vec::new(),
        };
        for window in lines.chunk_by(|a, b| a.window == b.window) {
            curves
                .middles
                .push((window[0].window as f64 + 0.5) * WINDOW);
            let start = curves.scores.len();
            curves.scores.resize(start + OFFSETS, 0.0);
            for line in window {
                profile.add(line.at * rate - REACH, &mut curves.scores[start..]);
            }
        }
        curves
    }

    fn windows(&self) -> impl Iterator<Item = (f64, &[f32; OFFSETS])> {
        self.middles
            .iter()
            .copied()
            .zip(self.scores.as_chunks::<OFFSETS>().0)
    }

    /// The best offset if the film also runs `drift` faster, and its score.
    fn best(&self, drift: f64) -> (f32, f64) {
        let mut total = vec![0.0f32; OFFSETS];
        for (middle, scores) in self.windows() {
            let shift = (middle * drift / COARSE).round() as i64;
            let (to, from) = if shift < 0 {
                (shift.unsigned_abs() as usize, 0)
            } else {
                (0, shift as usize)
            };
            if to >= OFFSETS || from >= OFFSETS {
                continue;
            }
            for (total, score) in total[to..].iter_mut().zip(&scores[from..]) {
                *total += score;
            }
        }
        let (at, best) = peak(&total);
        (best, offset(at))
    }
}

fn peak(scores: &[f32]) -> (usize, f32) {
    let mut best = (0, f32::NEG_INFINITY);
    for (at, &score) in scores.iter().enumerate() {
        if score > best.1 {
            best = (at, score);
        }
    }
    best
}

fn offset(index: usize) -> f64 {
    index as f64 * COARSE - REACH
}

/// One map per way of explaining the whole film: a fixed shift, a common speed, any drift.
pub(super) struct Whole {
    pub(super) shift: Fit,
    pub(super) speed: Fit,
    pub(super) drift: Option<Fit>,
    pub(super) coarse: Coarse,
}

/// What looking for a map without cuts already worked out for one with them.
pub(super) struct Coarse {
    rate: Rate,
    curves: Curves,
    speeds: [Rate; LIKELY],
}

/// The best shift at one rate.
#[derive(Clone, Copy)]
struct Tried {
    score: f32,
    rate: Rate,
    offset: f64,
}

pub(super) fn whole(profile: &Profile, lines: &[Line], stop: Stop) -> Option<Whole> {
    let try_rate = |rate: Rate| {
        let (at, score) = peak(&total(profile, lines, rate.as_f64()));
        Tried {
            score,
            rate,
            offset: offset(at),
        }
    };
    let shifted = try_rate(Rate::ONE);
    let mut speeds = Vec::with_capacity(SPEEDS.len());
    for rate in SPEEDS {
        if stop() {
            return None;
        }
        speeds.push(try_rate(rate));
    }
    speeds.sort_by(|a, b| b.score.total_cmp(&a.score));
    let sped = speeds[0];
    let nearest = if sped.score > shifted.score {
        sped
    } else {
        shifted
    };
    let curves = Curves::new(profile, lines, nearest.rate.as_f64());

    let mut best = (f32::NEG_INFINITY, 0.0, 0.0);
    for step in -DRIFTS..=DRIFTS {
        if stop() {
            return None;
        }
        let drift = f64::from(step) * DRIFT;
        let (score, offset) = curves.best(drift);
        if score > best.0 {
            best = (score, drift, offset);
        }
    }
    let (rate, offset) = refine_both(profile, lines, nearest.rate.as_f64() + best.1, best.2);
    let fixed =
        |rate: Rate, offset: f64| Fit::whole(rate, refine(profile, lines, rate.as_f64(), offset));
    Some(Whole {
        shift: fixed(shifted.rate, shifted.offset),
        speed: fixed(sped.rate, sped.offset),
        // A handful of lines close together can give any slope at all.
        drift: Rate::new((rate * 1e9) as u32, 1_000_000_000).map(|rate| Fit::whole(rate, offset)),
        coarse: Coarse {
            rate: nearest.rate,
            curves,
            speeds: std::array::from_fn(|at| speeds[at].rate),
        },
    })
}

/// The best offset within a coarse step or two, to 5 ms.
fn refine(profile: &Profile, lines: &[Line], rate: f64, near: f64) -> f64 {
    let score = |offset: f64| sum(profile, lines, |at| at * rate + offset);
    let mut best = (score(near), near);
    for step in [0.05, 0.01, 0.005] {
        let middle = best.1;
        for i in -5..=5 {
            let offset = middle + f64::from(i) * step;
            let score = score(offset);
            if score > best.0 {
                best = (score, offset);
            }
        }
    }
    best.1
}

/// The best rate and offset nearby, by moving where the first and last lines land.
fn refine_both(profile: &Profile, lines: &[Line], rate: f64, offset: f64) -> (f64, f64) {
    let (Some(first), Some(last)) = (lines.first(), lines.last()) else {
        return (rate, offset);
    };
    let span = (last.at - first.at).max(1.0);
    let line = |ends: (f64, f64)| {
        let rate = (ends.1 - ends.0) / span;
        (rate, ends.0 - first.at * rate)
    };
    let score = |ends: (f64, f64)| {
        let (rate, offset) = line(ends);
        sum(profile, lines, |at| at * rate + offset)
    };
    let mut ends = (first.at * rate + offset, last.at * rate + offset);
    let mut best = score(ends);
    for step in [0.2, 0.1, 0.05, 0.02, 0.01, 0.005] {
        // Each move gains, so this ends; the limit only bounds the work.
        for _ in 0..20 {
            let from = ends;
            for (a, b) in [
                (1.0, 0.0),
                (-1.0, 0.0),
                (0.0, 1.0),
                (0.0, -1.0),
                (1.0, 1.0),
                (-1.0, -1.0),
                (1.0, -1.0),
                (-1.0, 1.0),
            ] {
                let to = (from.0 + a * step, from.1 + b * step);
                let score = score(to);
                if score > best {
                    (best, ends) = (score, to);
                }
            }
            if ends == from {
                break;
            }
        }
    }
    line(ends)
}

/// The best maps with cuts, at the original speed and at the best other one. Fewer when a speed
/// needs no cut, or more than a map may have. `coarse` is from the same lines. `None` when
/// stopped.
pub(super) fn cut(
    profile: &Profile,
    lines: &[Line],
    coarse: &Coarse,
    stop: Stop,
) -> Option<Vec<Fit>> {
    let try_rate = |rate: Rate| {
        let penalty = CUT * profile.spread;
        let (score, runs) = if rate == coarse.rate {
            path(&coarse.curves, penalty)
        } else {
            path(&Curves::new(profile, lines, rate.as_f64()), penalty)
        };
        (score, rate, runs)
    };
    let mut found = vec![try_rate(Rate::ONE)];
    for rate in coarse.speeds {
        if stop() {
            return None;
        }
        let tried = try_rate(rate);
        match found.get(1) {
            Some(best) if best.0 >= tried.0 => {}
            _ => {
                found.truncate(1);
                found.push(tried);
            }
        }
    }
    let fits = found.iter();
    Some(
        fits.filter_map(|(_, rate, runs)| pieces(profile, lines, *rate, runs))
            .collect(),
    )
}

/// Windows in a row at one offset, from the middle of the first to the middle of the last.
#[derive(Clone, Copy, Debug)]
struct Run {
    from: f64,
    until: f64,
    offset: f64,
}

/// The best offset for each window, where changing it between two costs `penalty`.
fn path(curves: &Curves, penalty: f64) -> (f32, Vec<Run>) {
    let penalty = penalty as f32;
    let mut scores = vec![0.0f32; OFFSETS];
    // For each window, where a change would come from and which offsets came by one.
    let mut steps: Vec<(usize, Vec<bool>)> = Vec::with_capacity(curves.middles.len());
    for (_, window) in curves.windows() {
        let (from, best) = peak(&scores);
        let changed = best - penalty;
        let mut came = vec![false; OFFSETS];
        for ((score, came), fit) in scores.iter_mut().zip(&mut came).zip(window) {
            *came = changed > *score;
            *score = score.max(changed) + fit;
        }
        steps.push((from, came));
    }
    let (mut at, total) = peak(&scores);
    let mut runs: Vec<Run> = Vec::new();
    for (&middle, (from, came)) in curves.middles.iter().zip(&steps).rev() {
        match runs.last_mut() {
            Some(run) if run.offset == offset(at) => run.from = middle,
            _ => runs.push(Run {
                from: middle,
                until: middle,
                offset: offset(at),
            }),
        }
        if came[at] {
            at = *from;
        }
    }
    runs.reverse();
    (total, runs)
}

fn pieces(profile: &Profile, lines: &[Line], rate: Rate, runs: &[Run]) -> Option<Fit> {
    let mut joined: Vec<Run> = Vec::new();
    for run in runs {
        match joined.last_mut() {
            Some(last) if (last.offset - run.offset).abs() < SAME => last.until = run.until,
            _ => joined.push(*run),
        }
    }
    if joined.len() < 2 || joined.len() > TimingMap::MAX_SEGMENTS {
        return None;
    }
    for run in &mut joined {
        let from = lines.partition_point(|line| line.at < run.from - WINDOW / 2.0);
        let to = lines.partition_point(|line| line.at < run.until + WINDOW / 2.0);
        run.offset = refine(profile, &lines[from..to], rate.as_f64(), run.offset);
    }
    let fit = Fit {
        rate,
        pieces: joined
            .iter()
            .map(|run| Piece {
                from: run.from,
                until: run.until,
                offset: run.offset,
            })
            .collect(),
    };
    place_cuts(profile, lines, &fit)
}

/// Puts each cut where the lines around it fit best, looking between the middles of the two
/// stretches. A line that fits neither side counts against keeping it, so those of a scene the
/// film lacks fall in the gap.
pub(super) fn place_cuts(profile: &Profile, lines: &[Line], fit: &Fit) -> Option<Fit> {
    let rate = fit.rate.as_f64();
    let mut placed = fit.clone();
    let count = fit.pieces.len();
    placed.pieces[0].from = f64::NEG_INFINITY;
    placed.pieces[count - 1].until = f64::INFINITY;
    let middle = |piece: &Piece| {
        let from = piece.from.max(0.0);
        let until = piece.until.min(lines.last().map_or(0.0, |line| line.at));
        (from + until) / 2.0
    };
    for k in 1..count {
        let (before, after) = (fit.pieces[k - 1], fit.pieces[k]);
        let from = lines.partition_point(|line| line.at < middle(&before));
        let to = lines.partition_point(|line| line.at < middle(&after));
        let near = lines.get(from..to)?;
        let sums = |offset: f64| {
            let mut total = 0.0;
            let mut sums = vec![0.0];
            for line in near {
                total += profile.score(line.at * rate + offset).unwrap_or(0.0);
                sums.push(total);
            }
            sums
        };
        let (left, right) = (sums(before.offset), sums(after.offset));
        // Where the stretch before must end for the film to stay in order.
        let ends = |start: f64| start.min(start + (after.offset - before.offset) / rate - 2e-6);
        let removed = (before.offset - after.offset).max(0.0) / rate;
        let mut best: Option<(f64, f64)> = None;
        for start in near
            .iter()
            .flat_map(|line| [line.at, line.at + removed + 1e-3])
        {
            let kept = near.partition_point(|line| line.at < ends(start));
            let again = near.partition_point(|line| line.at < start);
            let score = left[kept] + right[near.len()] - right[again];
            if best.is_none_or(|(most, _)| score > most) {
                best = Some((score, start));
            }
        }
        let (_, start) = best?;
        placed.pieces[k - 1].until = ends(start);
        placed.pieces[k].from = start;
    }
    placed
        .pieces
        .iter()
        .all(|piece| piece.from < piece.until)
        .then_some(placed)
}
