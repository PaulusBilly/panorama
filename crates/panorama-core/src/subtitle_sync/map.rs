//! Times, and the map from a subtitle's times to the film's.
use super::{MAX_TIME, Span};

/// Microseconds from the start of the file.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Micros(pub i64);

impl Micros {
    pub const ZERO: Self = Self(0);

    pub fn from_millis(millis: i64) -> Option<Self> {
        millis.checked_mul(1_000).map(Self)
    }

    /// `None` for a number no file has.
    pub fn from_secs(secs: f64) -> Option<Self> {
        let micros = (secs * 1e6).round();
        (micros.abs() < 1e15).then_some(Self(micros as i64))
    }

    pub fn secs(self) -> f64 {
        self.0 as f64 / 1e6
    }

    pub fn checked_add(self, other: Self) -> Option<Self> {
        self.0.checked_add(other.0).map(Self)
    }

    pub fn checked_sub(self, other: Self) -> Option<Self> {
        self.0.checked_sub(other.0).map(Self)
    }
}

/// How fast the film runs against the subtitle, as an exact fraction between a half and two.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rate {
    num: u32,
    den: u32,
}

impl Rate {
    pub const ONE: Self = Self { num: 1, den: 1 };

    pub fn new(num: u32, den: u32) -> Option<Self> {
        let (a, b) = (u64::from(num), u64::from(den));
        if a == 0 || b == 0 || a > 2 * b || b > 2 * a {
            return None;
        }
        let (mut x, mut y) = (num, den);
        while y != 0 {
            (x, y) = (y, x % y);
        }
        Some(Self {
            num: num / x,
            den: den / x,
        })
    }

    pub fn as_f64(self) -> f64 {
        f64::from(self.num) / f64::from(self.den)
    }
}

/// One stretch of the subtitle between two cuts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Segment {
    /// The cues it covers: those starting from `from` and before `until`, as written.
    pub from: Micros,
    pub until: Micros,
    pub rate: Rate,
    pub offset: Micros,
}

impl Segment {
    /// Rounds to the nearest microsecond, halves up, on both sides of zero: a later time never
    /// lands before an earlier one.
    fn at(&self, time: Micros) -> Micros {
        let (num, den) = (i128::from(self.rate.num), i128::from(self.rate.den));
        let scaled = (2 * i128::from(time.0) * num + den).div_euclid(2 * den);
        let moved = scaled + i128::from(self.offset.0);
        Micros(moved.clamp(i64::MIN.into(), i64::MAX.into()) as i64)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MapError {
    Empty,
    /// More than [`TimingMap::MAX_SEGMENTS`].
    TooMany,
    /// Segments out of order, before or after the map.
    OutOfOrder,
    /// An offset past [`MAX_TIME`].
    OutOfRange,
}

/// Where each cue belongs in the film: its time as written × rate + offset, by segment.
///
/// The segments stay in order in the film as well. Where the film lacks a scene the subtitle
/// has, that leaves a gap between two segments, and the cues starting in it have no right time.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimingMap {
    segments: Vec<Segment>,
}

impl TimingMap {
    pub const MAX_SEGMENTS: usize = 8;

    pub fn new(segments: Vec<Segment>) -> Result<Self, MapError> {
        if segments.is_empty() {
            return Err(MapError::Empty);
        }
        if segments.len() > Self::MAX_SEGMENTS {
            return Err(MapError::TooMany);
        }
        if segments
            .iter()
            .any(|s| s.offset.0.unsigned_abs() > MAX_TIME.0.unsigned_abs())
        {
            return Err(MapError::OutOfRange);
        }
        let ordered = segments.iter().all(|s| s.from < s.until)
            && segments
                .windows(2)
                .all(|s| s[0].until <= s[1].from && s[0].at(s[0].until) <= s[1].at(s[1].from));
        if !ordered {
            return Err(MapError::OutOfOrder);
        }
        Ok(Self { segments })
    }

    /// One rate and offset for the whole subtitle.
    pub fn global(rate: Rate, offset: Micros) -> Result<Self, MapError> {
        Self::new(vec![Segment {
            from: Micros(i64::MIN),
            until: Micros(i64::MAX),
            rate,
            offset,
        }])
    }

    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    /// Where every cue goes, in the order given. A cue the film has no place for gets no length,
    /// at the cut, so it never shows. Cues that didn't overlap as written still don't: one that
    /// would run on past a cut ends where the next one starts.
    pub fn place(&self, spans: &[Span]) -> Vec<Span> {
        let mut placed: Vec<Span> = spans.iter().map(|span| self.place_one(*span)).collect();
        if self.segments.len() == 1 {
            return placed;
        }
        let mut order: Vec<usize> = (0..spans.len()).collect();
        order.sort_by_key(|&i| spans[i].start);
        for i in 0..spans.len() {
            let next = order.partition_point(|&o| {
                spans[o].start < spans[i].end || spans[o].start <= spans[i].start
            });
            if let Some(&next) = order.get(next) {
                placed[i].end = placed[i].end.min(placed[next].start).max(placed[i].start);
            }
        }
        placed
    }

    fn place_one(&self, span: Span) -> Span {
        let index = self.segments.partition_point(|s| s.until <= span.start);
        let nearest = &self.segments[index.min(self.segments.len() - 1)];
        if nearest.from <= span.start && span.start < nearest.until {
            // The whole cue goes by its start, so a cut never stretches one.
            return Span {
                start: nearest.at(span.start),
                end: nearest.at(span.end),
            };
        }
        let cut = if span.start < nearest.from {
            nearest.at(nearest.from)
        } else {
            nearest.at(nearest.until)
        };
        Span {
            start: cut,
            end: cut,
        }
    }
}
