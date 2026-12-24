//! Decides whether a map is worth applying.
use super::{
    CueTrack, Micros, SpeechActivity, TimingMap,
    evidence::{Judged, judge, judge_both, score},
    fit::{self, Coarse, Fit, Line, Stop},
    profile::Profile,
};

/// Lines of dialogue either track needs.
const FEWEST_LINES: usize = 30;
/// Lines a minute, below which a track only has signs or foreign speech.
const FEWEST_A_MINUTE: f64 = 1.5;
/// Held-out windows that must have something to say: about six minutes of dialogue.
const WINDOWS: usize = 6;
/// The same when the film was compared both ways, so that every window is held out once: more
/// evidence from about four minutes.
const WINDOWS_BOTH: usize = 8;
/// How far apart the maps found each way may put a line.
const SAME: f64 = 0.15;
/// How much of the subtitle must have been compared for its map to be sure to hold throughout.
const WHOLE: f64 = 0.9;
/// The share of them that must agree, through the film and in each quarter of it.
const AGREE: f64 = 0.6;
const AGREE_QUARTER: f64 = 0.5;
/// How many times the next best offset's score a map needs.
const MARGIN: f64 = 2.0;
/// Held-out windows that must agree for each stretch between cuts, and their margin. A stretch
/// only has to beat other offsets, since the rest of the film already matches.
const STRETCH_WINDOWS: usize = 1;
const STRETCH_MARGIN: f64 = 1.2;
/// How many times the held-out lines' score another rate must reach.
const BETTER: f64 = 1.05;
/// What each cut or other rate must add to that score besides, in spreads of one line's score.
const BETTER_BY: f64 = 10.0;
/// How much of the film must have been compared before a drift that no common speed explains
/// counts: a slope read off the opening is out by seconds at the end.
const DRIFT_COVERS: f64 = 0.6;
/// Moving every line by less than this changes nothing a viewer sees.
const UNSEEN: f64 = 0.15;

/// How sure a repair is.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Confidence {
    /// It passed on the part of the film there was something to compare with. A cut anywhere
    /// else would go unseen, so this is no reason to move the whole subtitle.
    Provisional,
    /// It passed, with some of the film disagreeing.
    Fair,
    /// Nearly all of the film was compared and agrees.
    Strong,
}

/// What a repair rests on. All of it comes from lines the map wasn't fitted to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Evidence {
    /// Half-minutes of the subtitle that could be compared, and how many agree.
    pub windows: u32,
    pub agreeing: u32,
    /// The part of the film they cover. Beyond it the map is a guess.
    pub from: Micros,
    pub until: Micros,
    /// The share of the subtitle's lines that could be compared, up to 1.
    pub coverage: f32,
    /// How many times the next best offset's match, at most 100.
    pub margin: f32,
}

/// Why a subtitle was left alone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reason {
    /// The subtitle has too few lines of dialogue, such as one with only signs.
    SparseSubtitle,
    /// What it is compared with has too few.
    SparseReference,
    /// The two share less than a few minutes of dialogue, or they agree as written but too much
    /// of the subtitle had nothing to be compared with.
    TooLittle,
    /// Nothing matches, as when it belongs to another film or episode.
    NoMatch,
    /// More than one offset fits about as well.
    Ambiguous,
    /// Part of the film matches and part doesn't: a cut that can't be placed, or another episode
    /// with the same opening.
    PartOnly,
    /// The caller asked to stop.
    Stopped,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Aligned {
        map: TimingMap,
        confidence: Confidence,
        evidence: Evidence,
    },
    /// The subtitle matches as written, through the whole film.
    AlreadyRight,
    Unsure(Reason),
}

/// Compares a subtitle with cues whose timing is right, such as the film's own. The reference may
/// stop early if only part of it has been read. `stop` is asked between steps, which take a few
/// milliseconds each for a film.
pub fn align(reference: &CueTrack, subject: &CueTrack, stop: &dyn Fn() -> bool) -> Verdict {
    let starts = reference.line_starts();
    if sparse(&starts) {
        return Verdict::Unsure(Reason::SparseReference);
    }
    decide(&Profile::of_lines(&starts), subject, stop)
}

/// Compares a subtitle with where speech was heard.
pub fn align_speech(
    activity: &SpeechActivity,
    subject: &CueTrack,
    stop: &dyn Fn() -> bool,
) -> Verdict {
    decide(&Profile::of_speech(activity), subject, stop)
}

/// Whether these lines are too few to be a film's dialogue.
pub(super) fn sparse(starts: &[f64]) -> bool {
    let (Some(first), Some(last)) = (starts.first(), starts.last()) else {
        return true;
    };
    starts.len() < FEWEST_LINES || (starts.len() as f64) < (last - first) / 60.0 * FEWEST_A_MINUTE
}

fn decide(profile: &Profile, subject: &CueTrack, stop: Stop) -> Verdict {
    let starts = subject.line_starts();
    if sparse(&starts) {
        return Verdict::Unsure(Reason::SparseSubtitle);
    }
    let lines: Vec<Line> = starts.iter().copied().map(Line::new).collect();
    match search(profile, &lines, stop) {
        None => Verdict::Unsure(Reason::Stopped),
        Some(Err(reason)) => Verdict::Unsure(reason),
        Some(Ok((fit, judged))) => settle(profile, &lines, &fit, &judged),
    }
}

/// Seconds from the first line to the last.
fn span(lines: &[Line]) -> f64 {
    match lines {
        [first, .., last] => last.at - first.at,
        _ => 0.0,
    }
}

/// Whether the held-out lines prefer `other` to `best`, by enough to make up for being less
/// simple.
fn better(profile: &Profile, lines: &[Line], best: &Fit, other: &Fit) -> bool {
    let (now, then) = (score(profile, lines, other), score(profile, lines, best));
    let another_rate = other.rate != best.rate;
    let share = if another_rate { BETTER } else { 1.0 };
    let added = other.cuts().saturating_sub(best.cuts()) + usize::from(another_rate);
    now > then.max(0.0) * share + BETTER_BY * added as f64 * profile.spread
}

fn fitted(lines: &[Line]) -> Vec<Line> {
    lines.iter().copied().filter(|l| !l.held_out).collect()
}

/// The simplest map without cuts that the held-out lines bear out, and what a search with them
/// can start from. `None` when stopped.
fn uncut(profile: &Profile, lines: &[Line], stop: Stop) -> Option<(Fit, Coarse)> {
    let whole = fit::whole(profile, &fitted(lines), stop)?;
    let mut best = whole.shift;
    if better(profile, lines, &best, &whole.speed) {
        best = whole.speed;
    }
    if let Some(drift) = whole.drift
        && better(profile, lines, &best, &drift)
    {
        let judged = judge(profile, lines, &drift);
        if judged.until - judged.from > DRIFT_COVERS * span(lines) {
            best = drift;
        }
    }
    Some((best, whole.coarse))
}

/// Whether two maps without cuts put every line in the same place.
fn agree(lines: &[Line], one: &Fit, other: &Fit) -> bool {
    [lines.first(), lines.last()]
        .into_iter()
        .flatten()
        .all(|line| {
            let apart = one.place(line.at).zip(other.place(line.at));
            apart.is_some_and(|(one, other)| (one - other).abs() <= SAME)
        })
}

/// Judges a map without cuts. With the whole film to compare with, the search is made again with
/// the two halves of the lines swapped, and must come to the same map: which windows happen to
/// be held out then no longer decides. `None` when stopped.
fn check_uncut(
    profile: &Profile,
    lines: &[Line],
    best: &Fit,
    stop: Stop,
) -> Option<Result<Judged, Reason>> {
    let judged = judge(profile, lines, best);
    if judged.covered < WHOLE {
        return Some(check(&judged, WINDOWS).map(|()| judged));
    }
    let swapped: Vec<Line> = lines.iter().map(|line| line.swapped()).collect();
    if fitted(&swapped).is_empty() {
        return Some(Err(Reason::TooLittle));
    }
    let (other, _) = uncut(profile, &swapped, stop)?;
    if !agree(lines, best, &other) {
        let reason = check(&judged, WINDOWS).err();
        return Some(Err(reason.unwrap_or(Reason::Ambiguous)));
    }
    let judged = judge_both(profile, lines, best, &other);
    Some(check(&judged, WINDOWS_BOTH).map(|()| judged))
}

/// The simplest map the held-out lines bear out. `None` when stopped.
fn search(profile: &Profile, lines: &[Line], stop: Stop) -> Option<Result<(Fit, Judged), Reason>> {
    let fitted = fitted(lines);
    if fitted.is_empty() {
        return Some(Err(Reason::TooLittle));
    }
    let (mut best, coarse) = uncut(profile, lines, stop)?;
    let reason = match check_uncut(profile, lines, &best, stop)? {
        Ok(judged) => return Some(Ok((best, judged))),
        Err(reason) => reason,
    };
    // Only now, since enough cuts can make anything match a little better.
    for cut in fit::cut(profile, &fitted, &coarse, stop)? {
        if better(profile, lines, &best, &cut) {
            best = cut;
        }
    }
    if best.cuts() == 0 {
        return Some(Err(reason));
    }
    if !every_stretch_holds(profile, lines, &best) {
        return Some(Err(Reason::PartOnly));
    }
    // Their lines have spoken for the cuts, so they may now say exactly where each one is.
    let best = fit::place_cuts(profile, lines, &best).unwrap_or(best);
    let judged = judge(profile, lines, &best);
    Some(check(&judged, WINDOWS).map(|()| (best, judged)))
}

fn check(judged: &Judged, fewest: usize) -> Result<(), Reason> {
    let count = judged.windows.len();
    if count < fewest {
        return Err(Reason::TooLittle);
    }
    let agree = |windows: &[bool], share: f64| {
        let agreeing = windows.iter().filter(|&&agrees| agrees).count();
        agreeing as f64 >= share * windows.len() as f64
    };
    if !agree(&judged.windows, AGREE) {
        let some = judged.agreeing() * 4 >= count;
        return Err(if some {
            Reason::PartOnly
        } else {
            Reason::NoMatch
        });
    }
    if judged.margin < MARGIN {
        return Err(Reason::Ambiguous);
    }
    let quarters = (0..4).map(|i| &judged.windows[count * i / 4..count * (i + 1) / 4]);
    if judged.lost || quarters.into_iter().any(|q| !agree(q, AGREE_QUARTER)) {
        return Err(Reason::PartOnly);
    }
    Ok(())
}

fn every_stretch_holds(profile: &Profile, lines: &[Line], fit: &Fit) -> bool {
    (0..fit.pieces.len()).all(|index| {
        let own: Vec<Line> = lines
            .iter()
            .copied()
            .filter(|line| fit.piece(line.at) == Some(index))
            .collect();
        let judged = judge(profile, &own, fit);
        judged.agreeing() >= STRETCH_WINDOWS
            && judged.agreeing() as f64 >= AGREE * judged.windows.len() as f64
            && judged.margin >= STRETCH_MARGIN
    })
}

fn settle(profile: &Profile, lines: &[Line], fit: &Fit, judged: &Judged) -> Verdict {
    let moves = lines.iter().any(|line| {
        fit.place(line.at)
            .is_none_or(|at| (at - line.at).abs() > UNSEEN)
    });
    // A cut near either end wins little of the whole score, and has already had to earn its place.
    let as_good = fit.cuts() == 0
        && score(profile, lines, &Fit::unchanged()) * BETTER >= score(profile, lines, fit);
    if !moves || as_good {
        return if judged.covered < WHOLE {
            Verdict::Unsure(Reason::TooLittle)
        } else {
            Verdict::AlreadyRight
        };
    }
    let (Some(map), Some(from), Some(until)) = (
        fit.map(),
        Micros::from_secs(judged.from),
        Micros::from_secs(judged.until),
    ) else {
        return Verdict::Unsure(Reason::PartOnly);
    };
    let agreeing = judged.agreeing();
    let strong = judged.until - judged.from > 0.8 * span(lines)
        && agreeing as f64 >= 0.8 * judged.windows.len() as f64;
    Verdict::Aligned {
        map,
        confidence: if judged.covered < WHOLE {
            Confidence::Provisional
        } else if strong {
            Confidence::Strong
        } else {
            Confidence::Fair
        },
        evidence: Evidence {
            windows: judged.windows.len() as u32,
            agreeing: agreeing as u32,
            from,
            until,
            coverage: judged.covered as f32,
            margin: judged.margin.min(100.0) as f32,
        },
    }
}
