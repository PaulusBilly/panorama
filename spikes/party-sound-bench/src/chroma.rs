//! Chromaprint's own C library, and a matcher over its prints that keeps Panorama's rules for
//! evidence, so only the fingerprint differs.
use std::{collections::VecDeque, ffi::c_int, ptr};

#[repr(C)]
struct Context {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn chromaprint_new(algorithm: c_int) -> *mut Context;
    fn chromaprint_free(ctx: *mut Context);
    fn chromaprint_start(ctx: *mut Context, rate: c_int, channels: c_int) -> c_int;
    fn chromaprint_feed(ctx: *mut Context, data: *const i16, size: c_int) -> c_int;
    fn chromaprint_get_raw_fingerprint(
        ctx: *mut Context,
        fingerprint: *mut *mut u32,
        size: *mut c_int,
    ) -> c_int;
    fn chromaprint_clear_fingerprint(ctx: *mut Context) -> c_int;
    fn chromaprint_get_item_duration(ctx: *mut Context) -> c_int;
    fn chromaprint_get_sample_rate(ctx: *mut Context) -> c_int;
    fn chromaprint_dealloc(ptr: *mut std::ffi::c_void);
}

pub const RATE: usize = 11_025;
const DEFAULT: c_int = 1;

/// One running fingerprint of mono 11 025 Hz audio.
pub struct Printer(*mut Context);

impl Printer {
    pub fn new() -> Self {
        // SAFETY: a fresh context, freed once in `drop`.
        unsafe {
            let ctx = chromaprint_new(DEFAULT);
            assert!(!ctx.is_null() && chromaprint_start(ctx, RATE as c_int, 1) == 1);
            assert_eq!(chromaprint_get_sample_rate(ctx) as usize, RATE);
            Self(ctx)
        }
    }

    /// Seconds between prints.
    pub fn every(&self) -> f64 {
        // SAFETY: the context lives as long as `self`.
        f64::from(unsafe { chromaprint_get_item_duration(self.0) }) / RATE as f64
    }

    /// The prints `samples` completed.
    pub fn feed(&mut self, samples: &[i16]) -> Vec<u32> {
        // SAFETY: the pointers are valid for the call, and the library's copy is freed here.
        unsafe {
            assert_eq!(
                chromaprint_feed(self.0, samples.as_ptr(), samples.len() as c_int),
                1
            );
            let (mut data, mut size) = (ptr::null_mut(), 0);
            if chromaprint_get_raw_fingerprint(self.0, &mut data, &mut size) != 1 {
                return Vec::new();
            }
            let prints = if size > 0 {
                std::slice::from_raw_parts(data, size as usize).to_vec()
            } else {
                Vec::new()
            };
            chromaprint_dealloc(data.cast());
            chromaprint_clear_fingerprint(self.0);
            prints
        }
    }
}

impl Drop for Printer {
    fn drop(&mut self) {
        // SAFETY: created in `new`, freed once.
        unsafe { chromaprint_free(self.0) }
    }
}

const STRETCH: usize = 97;
const APART: f64 = 0.08;
const AGREE: usize = 3;
const MOVED_FROM: usize = 2;
const GIVE_UP: u32 = 10;
const SEARCH_EVERY: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Listening,
    Matched(f64),
    NoMatch,
    DifferentCut,
}

/// The same evidence as `align.rs`: twelve-second stretches that match closely and nowhere
/// else, three separate ones to agree, two to say it moved.
pub struct Aligner {
    every: f64,
    close: f64,
    /// This copy's prints, one stream per phase, each a fraction of `every` later.
    mine: Vec<VecDeque<u32>>,
    theirs: VecDeque<u32>,
    searched: usize,
    used_to: usize,
    found: Vec<f64>,
    held: Option<f64>,
    misses: u32,
    missed_to: usize,
    stopped: bool,
}

impl Aligner {
    pub fn new(every: f64, phases: usize, close: f64) -> Self {
        Self {
            every,
            close,
            mine: vec![VecDeque::new(); phases],
            theirs: VecDeque::new(),
            searched: 0,
            used_to: 0,
            found: Vec::new(),
            held: None,
            misses: 0,
            missed_to: 0,
            stopped: false,
        }
    }

    pub fn state(&self) -> State {
        match self.held {
            _ if self.stopped => State::DifferentCut,
            Some(offset) => State::Matched(offset),
            None if self.misses >= GIVE_UP => State::NoMatch,
            None => State::Listening,
        }
    }

    pub fn hear(&mut self, phase: usize, prints: &[u32]) {
        self.mine[phase].extend(prints);
    }

    pub fn host(&mut self, prints: &[u32]) {
        self.theirs.extend(prints);
        if !self.stopped && self.theirs.len() >= self.searched + SEARCH_EVERY {
            self.searched = self.theirs.len();
            self.look();
        }
    }

    fn step(&self) -> f64 {
        self.every / self.mine.len() as f64
    }

    /// The share of bits apart with this copy `steps` behind, and where the stretch lies.
    fn compare(&self, steps: i32) -> Option<(f64, usize, usize)> {
        let phases = self.mine.len() as i32;
        let (shift, phase) = (steps.div_euclid(phases), steps.rem_euclid(phases) as usize);
        let mine = &self.mine[phase];
        let to = (self.theirs.len() as i32).min(mine.len() as i32 - shift);
        let from = to - STRETCH as i32;
        if from < 0 || from + shift < 0 {
            return None;
        }
        let apart: u32 = (from..to)
            .map(|at| (self.theirs[at as usize] ^ mine[(at + shift) as usize]).count_ones())
            .sum();
        Some((
            f64::from(apart) / (STRETCH * 32) as f64,
            from as usize,
            to as usize,
        ))
    }

    fn look(&mut self) {
        let step = self.step();
        let agree_within = (step * 1.5).max(0.075);
        if let Some(held) = self.held {
            let at = (held / step).round() as i32;
            let near = (at - 2..=at + 2)
                .filter_map(|steps| self.compare(steps))
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((share, from, to)) = near
                && share <= self.close + 0.06
            {
                if from >= self.used_to {
                    self.bear_out(to);
                }
                return;
            }
        }
        // Three minutes back at most, as `align.rs` keeps.
        let reach = (180.0 / step) as i32;
        let shares: Vec<_> = (-reach..=reach)
            .filter_map(|steps| self.compare(steps).map(|found| (steps, found)))
            .collect();
        let Some(&(steps, (best, from, to))) = shares.iter().min_by(|a, b| a.1.0.total_cmp(&b.1.0))
        else {
            return;
        };
        if (shares.len() as f64) * step < 10.0 {
            return;
        }
        let same = (0.5 / step).ceil() as i32;
        let elsewhere = shares
            .iter()
            .filter(|(other, _)| (other - steps).abs() > same)
            .map(|(_, (share, ..))| *share)
            .fold(f64::INFINITY, f64::min);
        if best > self.close || elsewhere - best < APART {
            let end = self.theirs.len();
            if end >= self.missed_to + STRETCH {
                (self.missed_to, self.misses) = (end, self.misses + 1);
            }
            return;
        }
        if from < self.used_to {
            return;
        }
        let offset = self.refine(steps, best);
        if self
            .held
            .is_some_and(|held| (offset - held).abs() <= step.max(0.15))
        {
            self.bear_out(to);
            return;
        }
        (self.used_to, self.misses) = (to, 0);
        if !self
            .found
            .iter()
            .all(|f| (f - offset).abs() <= agree_within)
        {
            self.found.clear();
        }
        self.found.push(offset);
        if self.held.is_some() {
            self.stopped = self.found.len() >= MOVED_FROM;
        } else if self.found.len() >= AGREE {
            self.found.sort_unstable_by(f64::total_cmp);
            self.held = Some(self.found[self.found.len() / 2]);
            self.bear_out(to);
        }
    }

    /// The low point of a parabola through the best place and its neighbours.
    fn refine(&self, steps: i32, best: f64) -> f64 {
        let near = |steps| self.compare(steps).map_or(best, |(share, ..)| share);
        let (before, after) = (near(steps - 1), near(steps + 1));
        let bend = before - 2.0 * best + after;
        let part = if bend > 1e-9 {
            ((before - after) / (2.0 * bend)).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        (f64::from(steps) + part) * self.step()
    }

    fn bear_out(&mut self, to: usize) {
        (self.used_to, self.misses) = (to, 0);
        self.found.clear();
    }
}
