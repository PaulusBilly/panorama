//! How well one person's source keeps up with the film, told to the host alone.
use serde::{Deserialize, Serialize};

/// No connection is this fast, and no film needs it: anything above is a bad reading.
const MAX_KBPS: u32 = 10_000_000;
/// About eighteen hours: more than any player holds.
const MAX_AHEAD_S: u16 = u16::MAX;
/// Rates travel in steps of this, so ordinary wobble is not news.
const STEP_KBPS: f64 = 100.0;
/// A changed health goes out at most this often.
pub(super) const CHANGED_EVERY_MS: i64 = 3_000;
/// An unchanged one goes out this often, while the player still measures it.
pub(super) const REPEAT_EVERY_MS: i64 = 9_000;
/// The host takes one from each member at most this often. Shorter than members send, for a
/// line that waited behind another on the way.
pub(super) const TAKEN_EVERY_MS: i64 = 2_000;
/// The host forgets one this old: it missed a repeat, so nothing says it still holds.
pub(super) const EXPIRES_MS: i64 = 15_000;

/// A download below this share of the film's bitrate can't keep up with it.
const SLOW_RATIO: f64 = 0.9;
/// Below it for this long is a slow connection, not a dip.
const SUSTAINED_MS: i64 = 10_000;

/// The least film to wait for after a stall, however fast the source is.
const MIN_REFILL: f64 = 3.0;
/// And the most: with a long buffer still to fill, the party is better off going on.
const MAX_REFILL: f64 = 15.0;
/// How much playing a slow source's refill should last for before it runs dry again.
const REFILL_LASTS: f64 = 60.0;
/// A slow source waits no longer than this for its larger refill: the party gives up at 30 s.
const REFILL_WITHIN: f64 = 20.0;

/// Seconds of film to hold before playing on after a stall. `usual` is the wait for a source
/// that just keeps up, or whose rates nobody measured. One with speed to spare resumes sooner;
/// a slower one holds more, or it would stop again at once.
pub fn refill_seconds(usual: f64, download_mbps: Option<f64>, film_mbps: Option<f64>) -> f64 {
    let known = |rate: Option<f64>| rate.filter(|rate| rate.is_finite() && *rate > 0.0);
    let (Some(download), Some(film)) = (known(download_mbps), known(film_mbps)) else {
        return usual;
    };
    let pace = download / film;
    if pace >= 1.0 {
        let least = MIN_REFILL.min(usual);
        return usual - (usual - least) * (pace - 1.0).min(1.0);
    }
    let lasting = usual + (1.0 - pace) * REFILL_LASTS;
    lasting.min(REFILL_WITHIN * pace).min(MAX_REFILL).max(usual)
}

/// Since when a source has sent slower than its film plays, without a break.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Shortfall {
    since_ms: Option<i64>,
    heard_ms: i64,
}

impl Shortfall {
    pub(super) fn hear(&mut self, now: i64, health: SourceHealth) {
        if now - self.heard_ms >= EXPIRES_MS {
            self.since_ms = None;
        }
        self.heard_ms = now;
        self.since_ms = match (health.download_kbps, health.film_kbps) {
            (Some(download), Some(film)) if f64::from(download) < f64::from(film) * SLOW_RATIO => {
                self.since_ms.or(Some(now))
            }
            _ => None,
        };
    }

    /// Whether it has been too slow for long enough to say so, and lately.
    pub(super) fn sustained(self, now: i64) -> bool {
        now - self.heard_ms < EXPIRES_MS
            && self
                .since_ms
                .is_some_and(|since| now - since >= SUSTAINED_MS)
    }
}

/// What a person's player last measured. An absent figure was not measured, which is not the
/// same as zero: a player with plenty loaded stops downloading.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceHealth {
    /// Whole seconds of film loaded ahead of the picture, rounded down.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ahead_s: Option<u16>,
    /// How fast the source sends while the player is asking for more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_kbps: Option<u32>,
    /// What the film needs on average.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub film_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trouble: Option<SourceTrouble>,
}

/// Why a source does not keep up. A closed set, so no address, status text or service name
/// ever crosses to another machine.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceTrouble {
    /// It asked for fewer requests.
    Limited,
    /// It turned the request away.
    Refused,
    /// It answered with an error of its own.
    ServerError,
    /// It stopped sending.
    Silent,
    /// It sends slower than the film plays.
    Slow,
}

impl SourceHealth {
    pub fn new(
        ahead_s: Option<f64>,
        download_mbps: Option<f64>,
        film_mbps: Option<f64>,
        trouble: Option<SourceTrouble>,
    ) -> Self {
        let rate = |mbps: Option<f64>| {
            mbps.filter(|mbps| mbps.is_finite() && *mbps >= 0.0)
                .map(|mbps| (mbps * 1000.0 / STEP_KBPS).round() * STEP_KBPS)
                .map(|kbps| kbps.min(f64::from(MAX_KBPS)) as u32)
        };
        Self {
            ahead_s: ahead_s
                .filter(|ahead| ahead.is_finite() && *ahead >= 0.0)
                .map(|ahead| ahead.min(f64::from(MAX_AHEAD_S)) as u16),
            download_kbps: rate(download_mbps),
            film_kbps: rate(film_mbps),
            trouble,
        }
    }

    pub(super) fn fits(&self) -> bool {
        [self.download_kbps, self.film_kbps]
            .into_iter()
            .flatten()
            .all(|kbps| kbps <= MAX_KBPS)
    }
}
