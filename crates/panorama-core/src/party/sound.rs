//! What a film sounds like, small enough to send and useless for anything but comparing. Eight
//! times a second, seven bits say which neighbouring bands grew louder against each other over
//! the last quarter of a second. Volume, equaliser and codec barely move them, two moments of a
//! film seldom share them, and no speech or music can be rebuilt from them.
use std::collections::VecDeque;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

use super::protocol::MAX_POSITION;

pub const SOUND_BANDS: usize = 8;

/// Prints a second.
pub(super) const RATE: u32 = 8;
/// A guest takes its own prints this much more finely, to place the host's between them.
pub(super) const STEPS: u32 = 4;
pub(super) const STEP: f64 = 1.0 / (RATE * STEPS) as f64;
/// The bits that compare; the top one says there was something to hear.
pub(super) const BITS: u8 = 0x7f;
pub(super) const VOICED: u8 = 0x80;
/// Seconds of local audio kept, as levels.
const HISTORY: f64 = 180.0;
/// Each frame's length.
const FRAME: f64 = 0.05;
/// Each print compares this many seconds with the ones before them.
const WINDOW: f64 = 0.25;
/// Mean power below which nothing is heard: 60 dB under full scale.
const SILENCE: f64 = 1e-6;
/// Keeps a band nobody can hear from deciding a bit.
const FLOOR: f64 = 1e-9;
/// Prints in one message: five seconds.
pub(super) const MAX_PRINTS: usize = 40;
/// Prints the host gathers before it sends them: two seconds.
const SEND_FROM: u32 = 16;
const LAST_PRINT: u32 = MAX_POSITION as u32 * RATE;

/// The local player's loudness per band over 50 ms from `at` media seconds, in decibels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoundFrame {
    pub at: f64,
    pub bands: [f32; SOUND_BANDS],
}

/// Frames in order. Nothing heard before a `restarted` batch joins on to it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SoundBatch {
    pub restarted: bool,
    pub frames: Vec<SoundFrame>,
}

/// The host's prints from `start` on, counted in eighths of a second into its copy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoundPrint {
    /// After a seek or a track change: the ones before no longer count.
    pub restarted: bool,
    pub start: u32,
    #[serde(serialize_with = "to_hex", deserialize_with = "from_hex")]
    pub prints: Vec<u8>,
}

impl SoundPrint {
    pub(super) fn fits(&self) -> bool {
        (1..=MAX_PRINTS).contains(&self.prints.len())
            && self
                .start
                .checked_add(self.prints.len() as u32)
                .is_some_and(|end| end <= LAST_PRINT)
    }
}

fn to_hex<S: Serializer>(prints: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(
        &prints
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>(),
    )
}

fn from_hex<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
    let hex = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    let (pairs, odd) = hex.as_bytes().as_chunks::<2>();
    if !odd.is_empty() || pairs.len() > MAX_PRINTS {
        return Err(D::Error::custom("not sound prints"));
    }
    pairs
        .iter()
        .map(|[high, low]| Some(digit(*high)? << 4 | digit(*low)?))
        .collect::<Option<_>>()
        .ok_or_else(|| D::Error::custom("not sound prints"))
}

/// The local audio's last few minutes as one unbroken stretch, in running totals so the power
/// between any two moments is one subtraction.
#[derive(Debug, Default)]
pub(super) struct Ear {
    start: f64,
    /// One more than there are frames.
    totals: VecDeque<[f64; SOUND_BANDS]>,
}

impl Ear {
    pub(super) fn clear(&mut self) {
        self.totals.clear();
    }

    /// Takes one frame; `false` when it did not follow on and a new stretch began.
    fn push(&mut self, frame: &SoundFrame) -> bool {
        let joins = !self.totals.is_empty() && (frame.at - self.end()).abs() < FRAME / 2.0;
        if !joins {
            self.totals.clear();
            self.totals.push_back([0.0; SOUND_BANDS]);
            self.start = frame.at;
        }
        let mut total = self.totals.back().copied().unwrap_or_default();
        for (total, level) in total.iter_mut().zip(frame.bands) {
            *total += FRAME * 10f64.powf(f64::from(level.min(0.0)) / 10.0);
        }
        self.totals.push_back(total);
        while self.totals.len() as f64 * FRAME > HISTORY {
            self.totals.pop_front();
            self.start += FRAME;
        }
        joins
    }

    /// Takes a batch; `false` when any of it began a new stretch.
    pub(super) fn hear(&mut self, batch: &SoundBatch) -> bool {
        if batch.restarted {
            self.clear();
        }
        let mut joined = !batch.restarted;
        for frame in batch.frames.iter().filter(|frame| {
            (0.0..=MAX_POSITION).contains(&frame.at) && !frame.bands.iter().any(|b| b.is_nan())
        }) {
            joined &= self.push(frame);
        }
        joined
    }

    pub(super) fn end(&self) -> f64 {
        self.start + self.totals.len().saturating_sub(1) as f64 * FRAME
    }

    /// The moments a print can be taken at: each needs a window on both sides.
    pub(super) fn printable(&self) -> Option<(f64, f64)> {
        let (from, to) = (self.start + WINDOW, self.end() - WINDOW);
        (self.totals.len() > 1 && from <= to).then_some((from, to))
    }

    fn total(&self, at: f64) -> Option<[f64; SOUND_BANDS]> {
        let place = (at - self.start) / FRAME;
        // Rounding at either end of what was heard.
        let last = self.totals.len().checked_sub(1)? as f64;
        if place < -1e-6 || place > last + 1e-6 {
            return None;
        }
        let place = place.clamp(0.0, last);
        let below = self.totals.get(place as usize)?;
        let above = self.totals.get(place.ceil() as usize)?;
        let part = place.fract();
        Some(std::array::from_fn(|band| {
            below[band] + (above[band] - below[band]) * part
        }))
    }

    /// The print at `at` media seconds: 0 for silence.
    pub(super) fn print(&self, at: f64) -> Option<u8> {
        let (before, middle, after) = (
            self.total(at - WINDOW)?,
            self.total(at)?,
            self.total(at + WINDOW)?,
        );
        let mean = |from: &[f64; SOUND_BANDS], to: &[f64; SOUND_BANDS], band: usize| {
            ((to[band] - from[band]) / WINDOW).max(0.0)
        };
        let power = |from, to| -> f64 { (0..SOUND_BANDS).map(|band| mean(from, to, band)).sum() };
        if power(&before, &middle) < SILENCE || power(&middle, &after) < SILENCE {
            return Some(0);
        }
        let tilt = |from, to, band| {
            let level = |band| (mean(from, to, band) + FLOOR).ln();
            level(band) - level(band + 1)
        };
        Some((0..SOUND_BANDS - 1).fold(VOICED, |print, band| {
            let grew = tilt(&middle, &after, band) > tilt(&before, &middle, band);
            print | u8::from(grew) << band
        }))
    }
}

/// The host's side: turns what its player hears into messages.
#[derive(Debug, Default)]
pub(super) struct Printer {
    ear: Ear,
    next: Option<u32>,
    restarted: bool,
}

impl Printer {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn hear(&mut self, batch: &SoundBatch) -> Option<SoundPrint> {
        if !self.ear.hear(batch) {
            self.next = None;
            self.restarted = true;
        }
        let (from, to) = self.ear.printable()?;
        let rate = f64::from(RATE);
        let start = self.next.unwrap_or((from * rate).ceil() as u32);
        let end = (to * rate).floor() as u32 + 1;
        if end < start + SEND_FROM {
            return None;
        }
        let prints: Vec<u8> = (start..end.min(start + MAX_PRINTS as u32))
            .map_while(|index| self.ear.print(f64::from(index) / rate))
            .collect();
        self.next = Some(start + prints.len() as u32);
        let print = SoundPrint {
            restarted: std::mem::take(&mut self.restarted),
            start,
            prints,
        };
        print.fits().then_some(print)
    }
}
