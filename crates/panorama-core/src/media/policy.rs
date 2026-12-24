//! Measured buffering policy.

pub(super) const MAX_PARALLEL: usize = 4;

/// Player and transport measurements for one policy update.
#[derive(Clone, Debug)]
pub struct BufferingSample {
    /// Monotonic milliseconds.
    pub now_ms: u64,
    /// Player's forward buffer, if known.
    pub buffered_seconds: Option<f64>,
    /// Media bitrate in megabits per second.
    pub source_mbps: Option<f64>,
    /// Recent measured download rate.
    pub download_mbps: Option<f64>,
    /// True when active transfer is demanded by a reader.
    pub transfer_demanded: bool,
    /// Player is waiting for buffered media.
    pub buffering: bool,
    /// Playback is paused.
    pub paused: bool,
    /// Current playback speed multiplier.
    pub playback_speed: f64,
    /// Upstream is currently in cooldown.
    pub throttled: bool,
}

/// Connection cap and player buffer thresholds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BufferingDecision {
    /// Requested parallelism, between one and four.
    pub parallel: usize,
    /// The player has plenty buffered, so the proxy need only keep a little ahead of it.
    pub comfortable: bool,
    /// Forward buffer target, between 60 and 120 seconds.
    pub target_ahead_seconds: u32,
}

/// How long the buffer must have been shrinking, and by how much, before it counts as draining:
/// longer than one 2 MiB request takes to land.
const DRAIN_MS: u64 = 8_000;
const DRAIN_SECONDS: f64 = 3.0;
/// How far back the most it held still counts.
const DRAIN_WINDOW_MS: u64 = 30_000;
/// A buffer that has held this long is no longer draining.
const DRAIN_SETTLED_MS: u64 = 3_000;
/// Reports further apart than this say nothing about what happened in between.
const DRAIN_GAP_MS: u64 = 5_000;
/// How long a second connection has to raise the download above a comfortable buffer: twice
/// the window the rate is measured over.
const REFILL_MS: u64 = 10_000;
const RETRY_MS: u64 = 60_000;

/// Whether the forward buffer keeps shrinking. A film's bitrate is an average, so in a heavy
/// scene a download that matches it still falls behind; the buffer is what shows it.
#[derive(Default)]
struct Drain {
    /// The most the buffer held lately, and when.
    peak: Option<(u64, f64)>,
    /// The least it has held since, and when it first did.
    low: Option<(u64, f64)>,
    last: Option<(u64, f64)>,
}

impl Drain {
    fn observe(&mut self, now: u64, ahead: Option<f64>) -> bool {
        let Some(ahead) = ahead else {
            *self = Self::default();
            return false;
        };
        // Playing uses at most a second of buffer each second, so a bigger drop is a seek.
        let broken = self.last.is_some_and(|(at, seconds)| {
            let passed = now.saturating_sub(at);
            passed > DRAIN_GAP_MS || seconds - ahead > passed as f64 / 1000.0 * 1.5 + 1.0
        });
        self.last = Some((now, ahead));
        if broken
            || self
                .peak
                .is_none_or(|(at, peak)| ahead >= peak || now.saturating_sub(at) > DRAIN_WINDOW_MS)
        {
            self.peak = self.last;
            self.low = self.last;
        } else if self.low.is_none_or(|(_, low)| ahead < low) {
            self.low = self.last;
        }
        let falling = (self.low).is_some_and(|(at, _)| now.saturating_sub(at) < DRAIN_SETTLED_MS);
        falling
            && self.peak.is_some_and(|(at, peak)| {
                now.saturating_sub(at) >= DRAIN_MS && peak - ahead >= DRAIN_SECONDS
            })
    }
}

/// A second connection while the buffer is comfortable but losing.
struct Refill {
    /// The download before it.
    rate: f64,
    /// When it must have helped by; `None` once it has.
    until: Option<u64>,
}

struct Probe {
    rate: f64,
    until: u64,
    /// Connections before the probe, restored if it did not help.
    from: usize,
}

/// Stateful, synchronous throughput probing policy.
///
/// One connection is the default, as in other players: a host sees one viewer, and hosts
/// that cap connections per account (TorBox was measured at 20 per server) stay clear of the
/// cap when several people share it. A connection is added only after measurement shows the
/// download falling short of the film, or the buffer draining, and stays only if it raised the
/// download. Two are the usual most: a third is tried only while two deliver less than the film
/// itself, as on hosts that limit each connection.
pub struct BufferingPolicy {
    /// Connections that measurement has shown the source needs.
    parallel: usize,
    target: u32,
    next_probe: u64,
    active_since: Option<u64>,
    comfortable: bool,
    refill: Option<Refill>,
    next_refill: u64,
    probe: Option<Probe>,
    was_buffering: bool,
    drain: Drain,
}

impl Default for BufferingPolicy {
    fn default() -> Self {
        Self {
            parallel: 1,
            target: 60,
            next_probe: 5_000,
            active_since: None,
            comfortable: false,
            refill: None,
            next_refill: 0,
            probe: None,
            was_buffering: false,
            drain: Drain::default(),
        }
    }
}

impl BufferingPolicy {
    /// Creates the initial one-connection, 60-second policy.
    pub fn new() -> Self {
        Self::default()
    }

    /// The same, from `parallel` connections on.
    pub(super) fn starting_with(parallel: usize) -> Self {
        Self {
            parallel: parallel.clamp(1, MAX_PARALLEL),
            ..Self::default()
        }
    }

    /// The proxy supplies a rolling five-second rate. Compare complete windows
    /// before and after a probe so that startup and the old rate don't bias it.
    pub fn update(&mut self, sample: &BufferingSample) -> BufferingDecision {
        let now = sample.now_ms;
        let speed = sample.playback_speed.max(0.25);
        let ahead = sample
            .buffered_seconds
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|seconds| seconds / speed);
        let demand = sample
            .source_mbps
            .map(|rate| rate * speed)
            .filter(|rate| rate.is_finite() && *rate > 0.0);
        let rate = sample
            .download_mbps
            .filter(|rate| rate.is_finite() && *rate > 0.0);
        let draining = self.drain.observe(now, ahead.filter(|_| !sample.paused));
        let comfort_threshold = if self.comfortable || sample.paused {
            20.0
        } else {
            30.0
        };
        self.comfortable =
            !sample.buffering && ahead.is_some_and(|seconds| seconds >= comfort_threshold);

        if !self.comfortable || sample.paused || ahead.is_some_and(|s| s >= 50.) {
            self.refill = None;
        } else if let Some(refill) = &mut self.refill {
            let helped = rate.is_some_and(|rate| rate >= refill.rate * 1.1);
            if sample.throttled || refill.until.is_some_and(|until| now >= until && !helped) {
                self.refill = None;
                self.next_refill = now.saturating_add(RETRY_MS);
            } else if refill.until.is_some_and(|until| now >= until) {
                refill.until = None;
            }
        } else if sample.transfer_demanded
            && !sample.throttled
            && now >= self.next_refill
            && let Some(rate) = rate
            && (draining || demand.is_some_and(|demand| rate < demand * 1.1))
        {
            self.refill = Some(Refill {
                rate,
                until: Some(now.saturating_add(REFILL_MS)),
            });
        }

        let measurement = rate.zip(demand).filter(|_| {
            sample.transfer_demanded && !sample.paused && !sample.throttled && !self.comfortable
        });
        if let Some((rate, demand)) = measurement {
            let since = *self.active_since.get_or_insert(now);
            if sample.buffering && !self.was_buffering && rate > demand * 1.1 {
                self.target = (self.target + 15).min(120);
            }
            if let Some(probe) = &self.probe {
                if now >= probe.until {
                    // A connection that helped may be followed by another soon; one that
                    // didn't is not tried again for a minute.
                    let helped = rate >= probe.rate * 1.1;
                    if !helped {
                        self.parallel = probe.from;
                    }
                    self.probe = None;
                    self.next_probe = now.saturating_add(if helped { 10_000 } else { RETRY_MS });
                }
            } else if self.parallel < MAX_PARALLEL
                && now >= self.next_probe
                && now.saturating_sub(since) >= 5000
                && ahead.is_some_and(|seconds| seconds < 20.0)
                && if self.parallel == 1 {
                    draining || rate < demand * 1.2
                } else {
                    rate < demand
                }
            {
                self.probe = Some(Probe {
                    rate,
                    until: now.saturating_add(5000),
                    from: self.parallel,
                });
                self.parallel += 1;
            }
        } else {
            self.active_since = None;
            if let Some(probe) = self.probe.take() {
                self.parallel = probe.from;
                self.next_probe = now.saturating_add(RETRY_MS);
            }
            // A host that pushes back gets one connection until measurement asks again.
            if sample.throttled {
                self.parallel = 1;
                self.next_probe = now.saturating_add(RETRY_MS);
            }
        }
        self.was_buffering = sample.buffering;
        BufferingDecision {
            parallel: if self.refill.is_some() {
                self.parallel.max(2)
            } else if self.comfortable {
                1
            } else {
                self.parallel
            },
            comfortable: self.comfortable,
            target_ahead_seconds: self.target,
        }
    }
}

#[cfg(test)]
mod tests;
