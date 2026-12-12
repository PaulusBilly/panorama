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
    /// Forward buffer target, between 60 and 120 seconds.
    pub target_ahead_seconds: u32,
    /// Initial playback threshold.
    pub initial_buffer_seconds: u32,
    /// Rebuffer resume threshold.
    pub resume_buffer_seconds: u32,
}

struct Probe {
    rate: f64,
    until: u64,
}

/// Stateful, synchronous throughput probing policy.
pub struct BufferingPolicy {
    parallel: usize,
    target: u32,
    next_probe: u64,
    active_since: Option<u64>,
    comfortable: bool,
    refill: bool,
    probe: Option<Probe>,
    was_buffering: bool,
}

impl Default for BufferingPolicy {
    fn default() -> Self {
        Self {
            parallel: 3,
            target: 60,
            next_probe: 10_000,
            active_since: None,
            comfortable: false,
            refill: false,
            probe: None,
            was_buffering: false,
        }
    }
}

impl BufferingPolicy {
    /// Creates the initial three-connection, 60-second policy.
    pub fn new() -> Self {
        Self::default()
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
        let comfort_threshold = if self.comfortable || sample.paused {
            20.0
        } else {
            30.0
        };
        self.comfortable =
            !sample.buffering && ahead.is_some_and(|seconds| seconds >= comfort_threshold);

        if !self.comfortable || sample.paused || ahead.is_some_and(|s| s >= 50.) {
            self.refill = false;
        } else if sample.transfer_demanded
            && !sample.throttled
            && rate
                .zip(demand)
                .is_some_and(|(rate, demand)| rate < demand * 1.1)
        {
            self.refill = true;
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
                    if rate < probe.rate * 1.1 {
                        self.parallel = 3;
                    }
                    self.probe = None;
                    self.next_probe = now.saturating_add(60_000);
                }
            } else if self.parallel < MAX_PARALLEL
                && now >= self.next_probe
                && now.saturating_sub(since) >= 5000
                && ahead.is_some_and(|seconds| seconds < 20.0)
                && rate < demand * 1.2
            {
                self.probe = Some(Probe {
                    rate,
                    until: now.saturating_add(5000),
                });
                self.parallel = MAX_PARALLEL;
            }
        } else {
            self.active_since = None;
            if self.probe.take().is_some() || sample.throttled {
                self.next_probe = now.saturating_add(60_000);
            }
            self.parallel = 3;
        }
        self.was_buffering = sample.buffering;
        BufferingDecision {
            parallel: if self.refill {
                2
            } else if self.comfortable {
                1
            } else {
                self.parallel
            },
            target_ahead_seconds: self.target,
            initial_buffer_seconds: 5,
            resume_buffer_seconds: 5,
        }
    }
}

#[cfg(test)]
mod tests;
