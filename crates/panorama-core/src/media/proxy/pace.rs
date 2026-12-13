//! Spreads out what the proxy downloads while the player has plenty buffered, so other traffic
//! on the same connection waits behind less of it.
//!
//! All of a session's transfers share one allowance, a little above what playback uses. It
//! applies only while the player's own recent measurements say the buffer is healthy; an open,
//! seek, low buffer, retry, or silence from the player lifts it at once. Reading slower is all
//! this can do: the system's receive buffer and the server decide how bursts cross the network.

use super::session::{Session, State};
use crate::media::{lock, policy::BufferingSample};
use std::time::Duration;
use tokio::time::Instant;

/// Paced downloads run this much faster than playback, so the buffer still grows.
const HEADROOM: f64 = 1.5;
/// Seconds buffered before pacing starts, and below which it stops.
#[derive(Clone, Copy, Debug)]
pub(super) struct Band {
    pub start: f64,
    pub stop: f64,
}
/// The chunked transfer fills a long buffer first: it starts where its policy drops to one
/// connection.
pub(super) const CHUNKED: Band = Band {
    start: 30.0,
    stop: 20.0,
};
/// The adaptive transfer keeps 10 to 12 seconds, so waiting for more would never pace it.
pub(super) const ADAPTIVE: Band = Band {
    start: 10.0,
    stop: 6.0,
};
/// A measurement older than this no longer paces.
const SAMPLE_LIFETIME: Duration = Duration::from_millis(2500);
/// Samples this soon after an open or seek may still describe the old position.
const SETTLE: Duration = Duration::from_millis(250);
/// How long a retry or rate limit lifts the pace: the source is unreliable.
const UNSTEADY_FOR: Duration = Duration::from_secs(60);
/// What an idle transfer may catch up on at once.
const SLACK: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(super) struct Pace {
    /// Bytes per second, `None` at full speed, and when it runs out unless renewed.
    rate: Option<(f64, Instant)>,
    /// Full speed until then, whatever the player reports.
    lifted_until: Option<Instant>,
    /// When everything read so far is paid for.
    due: Option<Instant>,
}

impl Pace {
    pub fn sample(&mut self, sample: &BufferingSample, band: Band) {
        let now = Instant::now();
        let speed = sample.playback_speed.max(0.25);
        let enough = if self.rate.is_some() {
            band.stop
        } else {
            band.start
        };
        self.rate = sample
            .source_mbps
            .filter(|rate| rate.is_finite() && *rate > 0.0)
            .filter(|_| {
                !sample.buffering
                    && self.lifted_until.is_none_or(|until| now >= until)
                    && sample
                        .buffered_seconds
                        .is_some_and(|seconds| seconds.is_finite() && seconds / speed >= enough)
            })
            .map(|rate| (rate * 125_000.0 * speed * HEADROOM, now + SAMPLE_LIFETIME));
    }

    /// Full speed for at least `wait`.
    fn lift(&mut self, wait: Duration) {
        self.rate = None;
        self.due = None;
        let until = Instant::now() + wait;
        self.lifted_until = Some(self.lifted_until.map_or(until, |old| old.max(until)));
    }

    fn charge(&mut self, bytes: usize) {
        let now = Instant::now();
        if let Some((rate, _)) = self.rate {
            let from = self.due.unwrap_or(now).max(now - SLACK);
            self.due = Some(from + Duration::from_secs_f64(bytes as f64 / rate));
        }
    }

    /// When to look again, `None` when reading may go on.
    fn wait(&self) -> Option<Instant> {
        let (_, expires) = self.rate?;
        let until = self.due?.min(expires);
        (until > Instant::now()).then_some(until)
    }
}

impl Session {
    /// An open or seek: nothing known about the buffer still holds.
    pub(super) fn lift_for_reader(&self, state: &mut State) {
        state.pace.lift(SETTLE);
        self.lifted.notify_waiters();
    }

    /// A retry or rate limit.
    pub(super) fn lift_for_trouble(&self) {
        lock(&self.state).pace.lift(UNSTEADY_FOR);
        self.lifted.notify_waiters();
    }

    pub(super) fn pace_sample(&self, state: &mut State, sample: &BufferingSample) {
        if let Some(band) = self.pace {
            let paced = state.pace.rate.is_some();
            state.pace.sample(sample, band);
            if paced && state.pace.rate.is_none() {
                self.lifted.notify_waiters();
            }
        }
    }

    /// Accounts for `bytes` just read and waits until more may be. Call it outside the stall
    /// timeout: this wait is not the server's.
    pub(super) async fn paced(&self, bytes: usize) {
        lock(&self.state).pace.charge(bytes);
        loop {
            let lifted = self.lifted.notified();
            tokio::pin!(lifted);
            lifted.as_mut().enable();
            let Some(until) = lock(&self.state).pace.wait() else {
                return;
            };
            tokio::select! {
                () = lifted => {}
                () = tokio::time::sleep_until(until) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(seconds: f64, buffering: bool) -> BufferingSample {
        BufferingSample {
            now_ms: 0,
            buffered_seconds: Some(seconds),
            source_mbps: Some(8.0),
            download_mbps: None,
            transfer_demanded: true,
            buffering,
            paused: false,
            playback_speed: 1.0,
            throttled: false,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn paces_only_a_healthy_known_stream_with_hysteresis() {
        let mut pace = Pace::default();
        let rate = |pace: &Pace| pace.rate.map(|(rate, _)| rate as u64);
        for (seconds, buffering, expected) in [
            (29.0, false, None),
            (30.0, false, Some(1_500_000)),
            (20.0, false, Some(1_500_000)),
            (19.0, false, None),
            (25.0, false, None),
            (40.0, true, None),
        ] {
            pace.sample(&sample(seconds, buffering), CHUNKED);
            assert_eq!(rate(&pace), expected, "{seconds} {buffering}");
        }
        // Twice the speed uses the buffer, and needs the bytes, twice as fast.
        let fast = BufferingSample {
            playback_speed: 2.0,
            ..sample(59.0, false)
        };
        pace.sample(&fast, CHUNKED);
        assert_eq!(rate(&pace), None);
        pace.sample(
            &BufferingSample {
                buffered_seconds: Some(60.0),
                ..fast
            },
            CHUNKED,
        );
        assert_eq!(rate(&pace), Some(3_000_000));
        pace.sample(
            &BufferingSample {
                source_mbps: None,
                ..sample(60.0, false)
            },
            CHUNKED,
        );
        assert_eq!(rate(&pace), None);
    }

    #[tokio::test(start_paused = true)]
    async fn reads_average_the_rate_until_the_measurement_expires() {
        let mut pace = Pace::default();
        pace.sample(&sample(40.0, false), CHUNKED);
        pace.charge(1_500_000);
        let wait = pace.wait().unwrap().duration_since(Instant::now());
        assert_eq!(wait.as_millis(), 1000);
        pace.charge(30_000_000);
        // Never past the measurement's own life.
        let wait = pace.wait().unwrap().duration_since(Instant::now());
        assert_eq!(wait, SAMPLE_LIFETIME);
        tokio::time::advance(SAMPLE_LIFETIME).await;
        assert!(pace.wait().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_lift_outlasts_samples_that_may_be_stale() {
        let mut pace = Pace::default();
        pace.sample(&sample(40.0, false), CHUNKED);
        pace.charge(9_000_000);
        pace.lift(SETTLE);
        assert!(pace.wait().is_none());
        pace.sample(&sample(40.0, false), CHUNKED);
        assert!(pace.rate.is_none());
        tokio::time::advance(SETTLE).await;
        pace.sample(&sample(40.0, false), CHUNKED);
        assert!(pace.rate.is_some());
    }
}
