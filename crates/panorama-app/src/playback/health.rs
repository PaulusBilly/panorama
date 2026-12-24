//! Port of `components/usePlaybackHealth.ts`: wait estimate and heavy-source detection.

use panorama_core::party::{SourceHealth, SourceTrouble};
use std::time::{Duration, Instant};

/// A short-lived hint for the next automatic HTTP pick. Never persisted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Capacity {
    at: Instant,
    mbps: f64,
}

impl Capacity {
    pub fn budget(self, now: Instant) -> Option<f64> {
        (now.duration_since(self.at) < Duration::from_secs(600)).then_some(self.mbps * 0.8)
    }
}

/// Media that must be buffered ahead before mpv resumes, unless the player says otherwise.
const RESUME_BUFFER_SECONDS: f64 = crate::device::RESUME_SECONDS as f64;
const RATE_SAMPLES: usize = 10;
const HEAVY_MIN_SAMPLES: usize = 8;
/// Only a clear, repeated shortfall warrants the notice; brief dips recover on their own.
const HEAVY_RATIO: f64 = 0.6;
const HEAVY_MIN_REBUFFERS: u32 = 3;
/// With more media ready than this the downloader idles by design, so its rate says nothing.
const DEMAND_BUFFER_SECONDS: f64 = 30.0;

/// One transport measurement taken by the host; carries no URL or token.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LinkHealth {
    /// Source bitrate from size and duration.
    pub source_mbps: Option<f64>,
    /// Proxy download rate, or mpv's `cache-speed` when the proxy has none.
    pub download_mbps: Option<f64>,
    /// Whether the proxy has readers waiting for bytes.
    pub transfer_demanded: Option<bool>,
    /// Video the proxy holds beyond what the player has buffered.
    pub held_seconds: f64,
    /// What the player waits for now (`cache-pause-wait`), if known.
    pub wait_for: Option<f64>,
}

/// Average of the most recent download samples.
pub fn average_rate(samples: &[f64]) -> Option<f64> {
    let recent = &samples[samples.len().saturating_sub(RATE_SAMPLES)..];
    (!recent.is_empty()).then(|| recent.iter().sum::<f64>() / recent.len() as f64)
}

/// Seconds until enough media is buffered to resume.
pub fn estimate_buffer_wait(
    cache_seconds: Option<f64>,
    source_mbps: Option<f64>,
    download_mbps: Option<f64>,
    wait_for: Option<f64>,
) -> Option<f64> {
    let (source, download) = (source_mbps?, download_mbps?);
    if download <= 0.0 {
        return None;
    }
    let missing =
        (wait_for.unwrap_or(RESUME_BUFFER_SECONDS) - cache_seconds.unwrap_or(0.0)).max(0.0);
    Some(missing * source / download)
}

/// A source is too heavy once playback has stalled repeatedly and the sustained rate stays well below its need.
pub fn is_source_too_heavy(samples: &[f64], source_mbps: Option<f64>, rebuffers: u32) -> bool {
    let Some(source) = source_mbps else {
        return false;
    };
    if rebuffers < HEAVY_MIN_REBUFFERS || samples.len() < HEAVY_MIN_SAMPLES {
        return false;
    }
    average_rate(samples).is_some_and(|rate| rate < source * HEAVY_RATIO)
}

/// With less film than this loaded, trouble at the source is about to show in the picture.
const AT_RISK_SECONDS: f64 = 15.0;
/// A download below this share of the film's bitrate can't keep up with it.
const SLOW_RATIO: f64 = 0.9;

/// A source's latest retry: its status, when it answered, and whether it had gone quiet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Retry {
    pub status: Option<u16>,
    pub stalled: bool,
}

impl Retry {
    fn trouble(self) -> Option<SourceTrouble> {
        match self.status {
            Some(429) => Some(SourceTrouble::Limited),
            Some(401 | 403) => Some(SourceTrouble::Refused),
            Some(500..=599) => Some(SourceTrouble::ServerError),
            None => Some(SourceTrouble::Silent),
            Some(_) => self.stalled.then_some(SourceTrouble::Silent),
        }
    }
}

/// Rate with one decimal below 10 Mbps.
pub fn format_mbps(value: f64) -> String {
    if value >= 10.0 {
        format!("{}", value.round() as i64)
    } else {
        format!("{value:.1}")
    }
}

/// Wait in seconds, or minutes from one minute.
pub fn format_wait(seconds: f64) -> String {
    if seconds < 60.0 {
        format!("{} s", seconds.round().max(1.0) as i64)
    } else {
        format!("{} min", (seconds / 60.0).round() as i64)
    }
}

/// Accumulated playback health for the current source.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Health {
    samples: Vec<f64>,
    active_rates: std::collections::VecDeque<(Instant, f64)>,
    /// Most recent source bitrate.
    pub source_mbps: Option<f64>,
    /// Average recent demanded download rate.
    pub download_mbps: Option<f64>,
    /// Estimated seconds until playback resumes, only while buffering.
    pub wait_seconds: Option<f64>,
    /// Whether the source outpaces the connection.
    pub too_heavy: bool,
    /// The player was asking for more at the last measurement, so its download rate is current.
    demanding: bool,
    /// Film the proxy holds beyond the player's own buffer.
    held_seconds: f64,
}

impl Health {
    /// Only use consecutive foreground samples taken while filling a low buffer.
    /// A full player cache can pace the proxy down to the movie's own bitrate.
    pub fn capacity(&mut self, now: Instant, link: LinkHealth, filling: bool) -> Option<Capacity> {
        let rates = &mut self.active_rates;
        let Some(rate) = link.download_mbps.filter(|v| {
            filling && link.transfer_demanded == Some(true) && v.is_finite() && *v > 0.
        }) else {
            rates.clear();
            return None;
        };
        if let Some(&(last, _)) = rates.back() {
            let gap = now.duration_since(last);
            if gap < Duration::from_secs(1) {
                return None;
            }
            if gap > Duration::from_secs(3) {
                rates.clear();
            }
        }
        rates.push_back((now, rate));
        if rates.len() < 8 {
            return None;
        }
        let mut recent = [0.; 8];
        for (slot, (_, rate)) in recent.iter_mut().zip(rates.iter()) {
            *slot = *rate;
        }
        rates.pop_front();
        recent.sort_by(f64::total_cmp);
        Some(Capacity {
            at: now,
            mbps: recent[3],
        })
    }

    /// Fold one host measurement with the player state it was taken in.
    pub fn observe(
        &mut self,
        link: LinkHealth,
        buffering: bool,
        cache_seconds: Option<f64>,
        rebuffers: u32,
    ) {
        let demanding = link
            .transfer_demanded
            .unwrap_or(buffering || cache_seconds.unwrap_or(0.0) < DEMAND_BUFFER_SECONDS);
        self.demanding = demanding;
        self.held_seconds = link.held_seconds.max(0.0);
        if let Some(rate) = link.download_mbps.filter(|rate| rate.is_finite())
            && demanding
        {
            self.samples.push(rate);
        }
        let keep = RATE_SAMPLES * 3;
        if self.samples.len() > keep {
            self.samples.drain(..self.samples.len() - keep);
        }
        self.source_mbps = link.source_mbps.filter(|rate| rate.is_finite());
        self.download_mbps = average_rate(&self.samples);
        self.too_heavy = is_source_too_heavy(&self.samples, self.source_mbps, rebuffers);
        self.wait_seconds = buffering
            .then(|| {
                estimate_buffer_wait(
                    cache_seconds,
                    self.source_mbps,
                    self.download_mbps,
                    link.wait_for,
                )
            })
            .flatten();
    }

    /// What the party's host hears about this source. `retry` is one from the last moments, and
    /// counts only while little film is loaded: a player with minutes in hand rides it out.
    pub fn for_party(
        &self,
        cache_seconds: Option<f64>,
        buffering: bool,
        reconnecting: bool,
        retry: Option<Retry>,
    ) -> SourceHealth {
        let ahead = cache_seconds.map(|cache| cache + self.held_seconds);
        let download = self.download_mbps.filter(|_| self.demanding);
        let at_risk = buffering || ahead.is_none_or(|ahead| ahead < AT_RISK_SECONDS);
        let slow = buffering
            && matches!((download, self.source_mbps),
                (Some(download), Some(film)) if download < film * SLOW_RATIO);
        let trouble = retry
            .filter(|_| at_risk || reconnecting)
            .and_then(Retry::trouble)
            .or(reconnecting.then_some(SourceTrouble::Silent))
            .or(slow.then_some(SourceTrouble::Slow));
        SourceHealth::new(ahead, download, self.source_mbps, trouble)
    }

    pub fn loading_caption(&self, cache_seconds: Option<f64>) -> Option<String> {
        let speed = self
            .download_mbps
            .map(|rate| format!("{} Mbps", format_mbps(rate)));
        let buffer = cache_seconds
            .filter(|s| s.is_finite() && *s >= 0.)
            .map(|s| format!("{s:.1} s buffered"));
        match (speed, buffer) {
            (Some(rate), Some(buffer)) => Some(format!("{rate} · {buffer}")),
            (rate, buffer) => rate.or(buffer),
        }
    }

    /// The Buffering label, with the wait once it is long enough to matter.
    pub fn buffering_label(&self) -> String {
        match self.wait_seconds {
            Some(wait) if wait >= 5.0 => format!("Buffering · about {}", format_wait(wait)),
            _ => "Buffering".into(),
        }
    }

    /// Copy for the heavy-source notice, when its measurements exist.
    pub fn heavy_copy(&self) -> Option<String> {
        let (source, download) = (self.source_mbps?, self.download_mbps?);
        Some(format!(
            "This source needs about {} Mbps. The connection is delivering {} Mbps. Pause to let it download ahead, or choose a lighter source.",
            format_mbps(source),
            format_mbps(download)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loading_caption_shows_only_measured_values() {
        let mut health = Health::default();
        assert_eq!(health.loading_caption(None), None);
        assert_eq!(
            health.loading_caption(Some(0.)).as_deref(),
            Some("0.0 s buffered")
        );
        health.download_mbps = Some(8.7);
        assert_eq!(
            health.loading_caption(Some(2.3)).as_deref(),
            Some("8.7 Mbps · 2.3 s buffered")
        );
        assert_eq!(
            health.loading_caption(Some(f64::NAN)).as_deref(),
            Some("8.7 Mbps")
        );
    }

    /// Health after one measurement of a 15 Mbps film.
    fn measured(download: f64, demanded: bool, held: f64) -> Health {
        let mut health = Health::default();
        let link = LinkHealth {
            source_mbps: Some(15.0),
            download_mbps: Some(download),
            transfer_demanded: Some(true),
            held_seconds: held,
            wait_for: None,
        };
        health.observe(link, false, Some(1.0), 0);
        let link = LinkHealth {
            transfer_demanded: Some(demanded),
            ..link
        };
        health.observe(link, false, Some(1.0), 0);
        health
    }

    #[test]
    fn a_full_buffer_with_an_idle_download_reads_as_healthy() {
        let told = measured(0.0, false, 100.0).for_party(Some(40.0), false, false, None);
        assert_eq!(told, SourceHealth::new(Some(140.0), None, Some(15.0), None));
    }

    #[test]
    fn nothing_measured_says_nothing() {
        let told = Health::default().for_party(None, false, false, None);
        assert_eq!(told, SourceHealth::default());
    }

    #[test]
    fn each_kind_of_trouble_reads_apart() {
        let trouble = |status, stalled| {
            measured(9.0, true, 0.0)
                .for_party(Some(2.0), true, false, Some(Retry { status, stalled }))
                .trouble
        };
        assert_eq!(trouble(Some(429), false), Some(SourceTrouble::Limited));
        assert_eq!(trouble(Some(403), false), Some(SourceTrouble::Refused));
        assert_eq!(trouble(Some(502), false), Some(SourceTrouble::ServerError));
        assert_eq!(trouble(None, false), Some(SourceTrouble::Silent));
        assert_eq!(trouble(Some(206), true), Some(SourceTrouble::Silent));
        // An expired link is refreshed, so what is left is a download short of the film.
        assert_eq!(trouble(Some(410), false), Some(SourceTrouble::Slow));
    }

    #[test]
    fn trouble_stays_quiet_while_plenty_is_loaded() {
        let limited = Some(Retry {
            status: Some(429),
            stalled: false,
        });
        let health = measured(9.0, true, 60.0);
        assert_eq!(
            health.for_party(Some(5.0), false, false, limited).trouble,
            None
        );
        assert_eq!(
            health.for_party(Some(5.0), false, true, None).trouble,
            Some(SourceTrouble::Silent)
        );
        // Slower than the film matters once it stops the picture.
        assert_eq!(
            health.for_party(Some(5.0), false, false, None).trouble,
            None
        );
        assert_eq!(
            measured(40.0, true, 0.0)
                .for_party(Some(1.0), true, false, None)
                .trouble,
            None
        );
    }

    #[test]
    fn wait_estimate_cases() {
        let close = |value: Option<f64>, expected: f64| {
            assert!((value.unwrap() - expected).abs() < 0.05, "{value:?}");
        };
        close(
            estimate_buffer_wait(Some(0.0), Some(37.6), Some(1.4), None),
            214.9,
        );
        let at = |cache, source, download, wait| {
            estimate_buffer_wait(Some(cache), source, Some(download), wait)
        };
        close(at(4.0, Some(20.0), 10.0, None), 8.0);
        close(at(8.0, Some(20.0), 10.0, None), 0.0);
        // Opening a film waits for less.
        close(at(0.0, Some(20.0), 10.0, Some(1.5)), 3.0);
        assert_eq!(at(0.0, None, 10.0, None), None);
        assert_eq!(at(0.0, Some(20.0), 0.0, None), None);
    }

    #[test]
    fn a_source_is_heavy_only_after_repeated_stalls_with_a_sustained_shortfall() {
        let slow = [1.4; 10];
        assert!(is_source_too_heavy(&slow, Some(37.6), 3));
        assert!(!is_source_too_heavy(&slow, Some(37.6), 2));
        assert!(!is_source_too_heavy(&slow[..4], Some(37.6), 3));
        assert!(!is_source_too_heavy(&[30.0; 10], Some(37.6), 5));
        assert!(!is_source_too_heavy(&slow, None, 3));
    }

    #[test]
    fn only_recent_samples_are_averaged() {
        assert_eq!(average_rate(&[]), None);
        let mut samples = vec![100.0; 10];
        samples.extend([2.0; 10]);
        assert_eq!(average_rate(&samples), Some(2.0));
    }

    #[test]
    fn rates_and_waits_are_concise() {
        assert_eq!(format_mbps(37.6), "38");
        assert_eq!(format_mbps(1.43), "1.4");
        assert_eq!(format_wait(12.4), "12 s");
        assert_eq!(format_wait(0.2), "1 s");
        assert_eq!(format_wait(134.0), "2 min");
    }

    #[test]
    fn observing_links_drives_wait_label_and_notice() {
        let mut health = Health::default();
        let link = LinkHealth {
            source_mbps: Some(8.0),
            download_mbps: Some(2.0),
            transfer_demanded: Some(true),
            held_seconds: 0.0,
            wait_for: None,
        };
        health.observe(link, true, Some(0.0), 0);
        assert_eq!(health.buffering_label(), "Buffering · about 32 s");
        assert!(!health.too_heavy);
        health.observe(link, true, Some(7.0), 0);
        assert_eq!(health.buffering_label(), "Buffering");
        for _ in 0..8 {
            health.observe(link, false, Some(1.0), 3);
        }
        assert!(health.too_heavy);
        assert_eq!(health.wait_seconds, None);
        assert_eq!(
            health.heavy_copy().as_deref(),
            Some(
                "This source needs about 8.0 Mbps. The connection is delivering 2.0 Mbps. Pause to let it download ahead, or choose a lighter source."
            )
        );
    }

    #[test]
    fn idle_downloaders_do_not_count_as_samples() {
        let mut health = Health::default();
        let idle = LinkHealth {
            source_mbps: Some(8.0),
            download_mbps: Some(0.1),
            transfer_demanded: None,
            held_seconds: 0.0,
            wait_for: None,
        };
        health.observe(idle, false, Some(60.0), 1);
        assert_eq!(health.download_mbps, None);
        health.observe(idle, false, Some(10.0), 1);
        assert_eq!(health.download_mbps, Some(0.1));
    }
}

#[test]
fn capacity_requires_sustained_demand_and_expires() {
    let mut health = Health::default();
    let start = Instant::now();
    let at = |s| start + Duration::from_secs(s);
    let link = LinkHealth {
        download_mbps: Some(20.),
        transfer_demanded: Some(true),
        ..Default::default()
    };
    for s in 0..7 {
        assert!(health.capacity(at(s), link, true).is_none());
    }
    assert!(health.capacity(at(7), link, false).is_none());
    for s in 8..15 {
        assert!(health.capacity(at(s), link, true).is_none());
    }
    let burst = LinkHealth {
        download_mbps: Some(1000.),
        ..link
    };
    let estimate = health.capacity(at(15), burst, true).unwrap();
    assert_eq!(estimate.budget(at(16)), Some(16.));
    assert_eq!(estimate.budget(at(615)), None);
    assert!(health.capacity(at(30), link, true).is_none());
}
