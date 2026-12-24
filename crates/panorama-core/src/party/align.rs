//! Finds how far a member's copy runs from the host's by its sound, and keeps checking. One
//! match proves little: music repeats and silence matches silence. An offset counts only once
//! separate stretches of the film, each matching nowhere else, have agreed on it. Between two
//! copies that may be different episodes that can still be a song both play, so there it also
//! takes a stretch from well outside one, or more of them than a song has.
use std::{collections::VecDeque, ops::Range};

use super::{
    offset::TimelineOffset,
    sound::{BITS, Ear, RATE, STEP, STEPS, SoundBatch, SoundPrint, VOICED},
};

/// Prints compared at a time: twelve seconds.
const STRETCH: usize = 96;
/// How many of them must have something to hear in both copies.
const VOICED_FROM: u32 = STRETCH as u32 / 2;
/// Bits that may differ, as a share. Unrelated sound differs in about half.
const CLOSE: f64 = 0.30;
/// An offset already sure needs no search, so it may match a little less well.
const STILL_CLOSE: f64 = 0.36;
/// How much worse every other place must match.
const APART: f64 = 0.08;
/// Offsets this near the best are the same match.
const SAME_PEAK: i32 = (0.5 / STEP) as i32;
/// Offsets there must be to choose from: ten seconds of them.
const BREADTH: usize = (10.0 / STEP) as usize;
/// Separate stretches that must agree.
const AGREE: usize = 3;
/// How far their offsets may lie from each other.
const AGREE_WITHIN_MS: i32 = 75;
/// Longer than an opening or closing song lasts, with room to spare. An offset agreed in what
/// may be one needs another stretch this far from the first.
const PAST_THEME: u32 = 150 * RATE;
/// Stretches that settle it too, however many between them match nothing. A song has eight.
const ENOUGH: usize = 12;
/// Audible stretches in a row without a match that end a song. One at the start of an episode and
/// one at its end don't add up.
const SONG_OVER: u32 = 4;
/// An agreed offset that moves further than this means the copies are cut differently.
const MOVED_MS: i32 = 150;
/// Separate stretches that must agree it moved.
const MOVED_FROM: usize = 2;
/// Audible stretches in a row without a match before saying so: two minutes.
const GIVE_UP: u32 = 10;
/// Host prints kept: three minutes.
const HELD: usize = 180 * RATE as usize;
/// New host prints between searches: two seconds.
const SEARCH_EVERY: u32 = 2 * RATE;

/// What listening has found.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SoundMatch {
    /// This member isn't listening.
    #[default]
    Off,
    Listening,
    /// Agreed, but it may only be a theme two episodes share. It moves nothing.
    Likely(TimelineOffset),
    Matched(TimelineOffset),
    /// It matched before a jump; what plays now has yet to agree.
    Checking(TimelineOffset),
    /// Two minutes of sound and no match: another dub or mix, or copies too far apart.
    NoMatch,
    /// The offset moved partway through, so no one offset is right. Nothing more is tried.
    DifferentCut,
}

#[derive(Debug, Default)]
pub(super) struct Aligner {
    /// The copies are surely of the same film or episode, so no shared theme can pass for one.
    trusted: bool,
    mine: Ear,
    /// This copy's prints, one a step, and the step of the first.
    steps: VecDeque<u8>,
    first_step: i32,
    theirs: VecDeque<u8>,
    first_print: u32,
    searched_at: Option<u32>,
    /// Where the last stretch that counted ended, in the host's prints.
    used_to: u32,
    /// What separate stretches found, in a row and near each other, that isn't `held`'s: before
    /// there is one, towards it; after, against it.
    found: Vec<Found>,
    held: Option<Held>,
    /// Whether what plays since the last jump bears `held` out.
    borne_out: bool,
    misses: u32,
    /// The end of the last stretch counted as a miss.
    missed_to: u32,
    stopped: bool,
}

/// An agreed offset.
#[derive(Clone, Debug)]
struct Held {
    offset: TimelineOffset,
    /// Where the first stretch that agreed on it began, in the host's prints. Until it is
    /// sure, a stretch that matches nothing moves this on, and so does a jump: a theme can play
    /// twice.
    from: u32,
    /// Where each stretch that agreed began, until it is sure. The same one twice is one.
    agreed: Vec<u32>,
    /// Whether more than a shared theme speaks for it.
    sure: bool,
}

#[derive(Clone, Copy, Debug)]
struct Found {
    offset_ms: i32,
    /// The host's prints it was found in.
    from: u32,
    to: u32,
}

enum Search {
    Found(Found),
    /// Enough to hear, and nothing matched well or only here.
    Nothing,
    /// Too little to hear, or too little heard.
    Quiet,
}

impl Aligner {
    pub(super) fn state(&self) -> SoundMatch {
        match &self.held {
            _ if self.stopped => SoundMatch::DifferentCut,
            Some(held) if !held.sure => SoundMatch::Likely(held.offset),
            Some(held) if self.borne_out => SoundMatch::Matched(held.offset),
            Some(held) => SoundMatch::Checking(held.offset),
            None if self.misses >= GIVE_UP => SoundMatch::NoMatch,
            None => SoundMatch::Listening,
        }
    }

    /// Starts over, for other copies or because the member asked again.
    pub(super) fn forget(&mut self) {
        *self = Self {
            trusted: self.trusted,
            ..Self::default()
        };
    }

    /// Whether both copies are surely of the same film or episode.
    pub(super) fn trust(&mut self, trusted: bool) {
        self.trusted = trusted;
        if let Some(held) = &mut self.held {
            held.sure |= trusted;
        }
    }

    /// A jump or another track: what was heard no longer joins on, and the evidence has to be
    /// gathered again, but these are still the same two files. A jump from one song two episodes
    /// share to another they share makes neither offset sure.
    fn interrupted(&mut self) {
        if let Some(held) = self.held.as_mut().filter(|held| !held.sure) {
            held.agreed.clear();
        }
        self.found.clear();
        self.borne_out = false;
        self.used_to = 0;
        self.searched_at = None;
        self.misses = 0;
        self.missed_to = 0;
    }

    pub(super) fn hear(&mut self, batch: &SoundBatch) {
        if self.stopped {
            return;
        }
        if !self.mine.hear(batch) {
            self.steps.clear();
            self.interrupted();
        }
        let Some((from, to)) = self.mine.printable() else {
            return;
        };
        if self.steps.is_empty() {
            self.first_step = (from / STEP).ceil() as i32;
        }
        let next = self.first_step + self.steps.len() as i32;
        self.steps.extend(
            (next..=(to / STEP).floor() as i32)
                .map_while(|step| self.mine.print(f64::from(step) * STEP)),
        );
        while self.steps.len() > HELD * STEPS as usize {
            self.steps.pop_front();
            self.first_step += 1;
        }
    }

    pub(super) fn host(&mut self, print: &SoundPrint) {
        if self.stopped {
            return;
        }
        if print.restarted || print.start != self.last_print() {
            self.theirs.clear();
            self.first_print = print.start;
            self.interrupted();
        }
        self.theirs.extend(&print.prints);
        while self.theirs.len() > HELD {
            self.theirs.pop_front();
            self.first_print += 1;
        }
        let end = self.last_print();
        if self
            .searched_at
            .is_none_or(|at| end.saturating_sub(at) >= SEARCH_EVERY)
        {
            self.searched_at = Some(end);
            self.look();
        }
    }

    /// The host's print after the last one held.
    fn last_print(&self) -> u32 {
        self.first_print + self.theirs.len() as u32
    }

    fn look(&mut self) {
        // While an offset holds, look there first: once it is sure, most stretches need nothing
        // more. Until then only a match that would have counted without it does.
        if let Some(held) = &self.held {
            let sure = held.sure;
            let at = (held.offset.seconds() / STEP).round() as i32;
            let near = (at - 2..=at + 2)
                .filter_map(|steps| Some((steps, self.compare(steps)?)))
                .min_by(|a, b| a.1.0.total_cmp(&b.1.0));
            if let Some((_, (share, from, to))) = near
                && share <= STILL_CLOSE
            {
                if from < self.used_to {
                    return;
                }
                if sure {
                    self.bear_out(from, to);
                } else if let Search::Found(found) = self.search() {
                    self.found(found);
                }
                return;
            }
        }
        match self.search() {
            Search::Found(found) => self.found(found),
            Search::Nothing => {
                let end = self.last_print();
                if end >= self.missed_to + STRETCH as u32 {
                    self.missed_to = end;
                    self.misses = self.misses.saturating_add(1);
                    if let Some(held) = self.held.as_mut().filter(|held| !held.sure) {
                        held.from = end;
                        if self.misses >= SONG_OVER {
                            held.agreed.clear();
                        }
                    }
                    if self.misses >= GIVE_UP {
                        self.borne_out = false;
                        // The theme is over and nothing since agrees.
                        self.held.take_if(|held| !held.sure);
                    }
                }
            }
            Search::Quiet => {}
        }
    }

    fn bear_out(&mut self, from: u32, to: u32) {
        if let Some(held) = self.held.as_mut().filter(|held| !held.sure) {
            if held.agreed.is_empty() {
                held.from = from;
            }
            let apart = |at: &u32| at.abs_diff(from) >= STRETCH as u32;
            if held.agreed.iter().all(apart) {
                held.agreed.push(from);
            }
            held.sure = held.from.abs_diff(from) >= PAST_THEME || held.agreed.len() >= ENOUGH;
        }
        self.used_to = to;
        self.misses = 0;
        self.found.clear();
        self.borne_out = true;
    }

    fn found(&mut self, found: Found) {
        // The same seconds of film twice are one piece of evidence.
        if found.from < self.used_to {
            return;
        }
        if self
            .held
            .as_ref()
            .is_some_and(|held| (found.offset_ms - held.offset.millis()).abs() <= MOVED_MS)
        {
            self.bear_out(found.from, found.to);
            return;
        }
        self.used_to = found.to;
        self.misses = 0;
        let near = |other: &Found| (found.offset_ms - other.offset_ms).abs() <= AGREE_WITHIN_MS;
        if !self.found.iter().all(near) {
            self.found.clear();
        }
        self.found.push(found);
        if self.held.as_ref().is_some_and(|held| held.sure) {
            self.stopped = self.found.len() >= MOVED_FROM;
        } else if self.found.len() >= AGREE {
            let agreed: Vec<u32> = self.found.iter().map(|found| found.from).collect();
            let mut offsets: Vec<i32> = self.found.iter().map(|found| found.offset_ms).collect();
            offsets.sort_unstable();
            let middle = offsets[offsets.len() / 2];
            self.held = Some(Held {
                offset: TimelineOffset::from_millis((middle + 5).div_euclid(10) * 10),
                from: agreed[0],
                agreed,
                sure: self.trusted,
            });
            self.bear_out(found.from, found.to);
        }
    }

    /// The share of bits that differ with this copy running `steps` behind the host's, over
    /// the last stretch both have heard, and that stretch. `None` when there isn't one, or it
    /// is too quiet.
    fn compare(&self, steps: i32) -> Option<(f64, u32, u32)> {
        let (from, to) = self.overlap(steps)?;
        let (voiced, share) = self.apart(steps, from, 0..STRETCH);
        (voiced >= VOICED_FROM).then_some((share, from, to))
    }

    /// How many of the prints at `part` of the stretch from `from` both copies have something
    /// to hear in, and the share of their bits that differ.
    fn apart(&self, steps: i32, from: u32, part: Range<usize>) -> (u32, f64) {
        let theirs = (from - self.first_print) as usize;
        let mine = (from * STEPS) as i32 + steps - self.first_step;
        let (mut voiced, mut differ) = (0, 0);
        for index in part {
            let host = self.theirs[theirs + index];
            let here = self.steps[mine as usize + index * STEPS as usize];
            if host & here & VOICED != 0 {
                voiced += 1;
                differ += ((host ^ here) & BITS).count_ones();
            }
        }
        let share = f64::from(differ) / f64::from((voiced * BITS.count_ones()).max(1));
        (voiced, share)
    }

    /// Whether every third of the stretch matches. Well over half of one can be a theme two
    /// films share, with the rest of it nothing alike.
    fn throughout(&self, steps: i32, from: u32) -> bool {
        const THIRD: usize = STRETCH / 3;
        (0..3).all(|third| {
            let part = third * THIRD..(third + 1) * THIRD;
            let (voiced, share) = self.apart(steps, from, part);
            voiced < THIRD as u32 / 4 || share <= CLOSE
        })
    }

    /// The host's last [`STRETCH`] prints that both copies cover at this offset.
    fn overlap(&self, steps: i32) -> Option<(u32, u32)> {
        let per = STEPS as i32;
        let last_step = self.first_step + self.steps.len() as i32 - 1;
        let to = (self.last_print() as i32).min((last_step - steps).div_euclid(per) + 1);
        let from = to - STRETCH as i32;
        (from >= self.first_print as i32 && from * per + steps >= self.first_step)
            .then_some((from as u32, to as u32))
    }

    fn search(&self) -> Search {
        if self.theirs.len() < STRETCH || self.steps.is_empty() {
            return Search::Quiet;
        }
        let per = STEPS as i32;
        let limit = (f64::from(TimelineOffset::LIMIT_MS) / 1000.0 / STEP) as i32;
        let last_step = self.first_step + self.steps.len() as i32;
        let lowest = (self.first_step - self.last_print() as i32 * per).max(-limit);
        let highest = (last_step - self.first_print as i32 * per).min(limit);
        let shares: Vec<(i32, f64, u32, u32)> = (lowest..=highest)
            .filter_map(|steps| {
                let (share, from, to) = self.compare(steps)?;
                Some((steps, share, from, to))
            })
            .collect();
        let Some(&(steps, best, from, to)) = shares.iter().min_by(|a, b| a.1.total_cmp(&b.1))
        else {
            return Search::Quiet;
        };
        let elsewhere = shares
            .iter()
            .filter(|(other, ..)| (other - steps).abs() > SAME_PEAK)
            .map(|(_, share, ..)| *share)
            .fold(f64::INFINITY, f64::min);
        // With little to compare it against, a match could as well be one of many.
        if shares.len() < BREADTH {
            return Search::Quiet;
        }
        if best > CLOSE || elsewhere - best < APART || !self.throughout(steps, from) {
            return Search::Nothing;
        }
        Search::Found(Found {
            offset_ms: self.refine(f64::from(steps) * STEP, from),
            from,
            to,
        })
    }

    /// The offset to a few milliseconds: the middle of where the match is at its best.
    fn refine(&self, near: f64, from: u32) -> i32 {
        let theirs = (from - self.first_print) as usize;
        let shares: Vec<(i32, u32)> = (-16..=16)
            .map(|fives| {
                let offset = near + f64::from(fives) * 0.005;
                let differ = (0..STRETCH)
                    .map(|index| {
                        let host = self.theirs[theirs + index];
                        let at = f64::from(from + index as u32) / f64::from(RATE) + offset;
                        match self.mine.print(at) {
                            Some(here) if host & here & VOICED != 0 => {
                                ((host ^ here) & BITS).count_ones()
                            }
                            _ => BITS.count_ones() / 2,
                        }
                    })
                    .sum();
                (fives, differ)
            })
            .collect();
        let best = shares.iter().map(|(_, differ)| *differ).min().unwrap_or(0);
        // Near the top neighbouring offsets differ by a few bits of noise.
        let slack = STRETCH as u32 * BITS.count_ones() / 50;
        let top: Vec<i32> = shares
            .iter()
            .filter(|(_, differ)| *differ <= best + slack)
            .map(|(fives, _)| *fives)
            .collect();
        let middle = top.iter().sum::<i32>() as f64 / top.len().max(1) as f64;
        ((near + middle * 0.005) * 1000.0).round() as i32
    }
}
