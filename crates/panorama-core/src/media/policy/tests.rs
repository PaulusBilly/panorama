//! Test equivalents from `tests/unit/buffering-policy.test.ts`.
use super::*;
fn sample(now_ms: u64) -> BufferingSample {
    BufferingSample {
        now_ms,
        buffered_seconds: Some(10.0),
        source_mbps: Some(8.0),
        download_mbps: Some(8.0),
        transfer_demanded: true,
        buffering: false,
        paused: false,
        playback_speed: 1.0,
        throttled: false,
    }
}

#[test]
fn does_not_probe_capacity_during_paused_or_intentionally_idle_downloads() {
    let mut policy = BufferingPolicy::new();
    for now in (0..=60000).step_by(1000) {
        let mut value = sample(now);
        value.transfer_demanded = false;
        assert_eq!(policy.update(&value).parallel, 1);
    }
    let mut value = sample(61000);
    value.paused = true;
    assert_eq!(policy.update(&value).parallel, 1);
}
#[test]
fn reverts_an_extra_connection_when_useful_throughput_does_not_improve() {
    let mut policy = BufferingPolicy::new();
    for now in (0..5000).step_by(1000) {
        assert_eq!(policy.update(&sample(now)).parallel, 1);
    }
    assert_eq!(policy.update(&sample(5000)).parallel, 2);
    for now in (6000..10000).step_by(1000) {
        policy.update(&sample(now));
    }
    assert_eq!(policy.update(&sample(10000)).parallel, 1);
}
#[test]
fn retains_a_useful_increase_then_respects_throttling_and_buffer_limits() {
    let mut policy = BufferingPolicy::new();
    for now in (0..=5000).step_by(1000) {
        policy.update(&sample(now));
    }
    for now in (6000..10000).step_by(1000) {
        let mut value = sample(now);
        value.download_mbps = Some(16.0);
        policy.update(&value);
    }
    let mut value = sample(10000);
    value.download_mbps = Some(16.0);
    assert_eq!(policy.update(&value).parallel, 2);
    value.now_ms = 10001;
    value.throttled = true;
    assert_eq!(policy.update(&value).parallel, 1);
    assert_eq!(policy.update(&value).parallel, 1);
    for now in (16000..100000).step_by(1000) {
        let mut value = sample(now);
        value.buffering = now % 2000 == 0;
        value.download_mbps = Some(20.0);
        let decision = policy.update(&value);
        assert!((1..=4).contains(&decision.parallel));
        assert!(decision.target_ahead_seconds <= 120);
    }
}
#[test]
fn comfortable_buffer_uses_one_connection_and_idle_cancels_probe() {
    let mut policy = BufferingPolicy::new();
    for now in (0..=10000).step_by(1000) {
        let mut value = sample(now);
        value.buffered_seconds = Some(80.0);
        assert_eq!(policy.update(&value).parallel, 1);
    }
    let mut policy = BufferingPolicy::new();
    for now in (0..=5000).step_by(1000) {
        policy.update(&sample(now));
    }
    let mut value = sample(5001);
    value.paused = true;
    assert_eq!(
        policy.update(&value).parallel,
        1,
        "pausing cancels the probe"
    );
    value.throttled = true;
    for _ in 0..10 {
        assert!(policy.update(&value).parallel >= 1);
    }
}

#[test]
fn probes_only_with_short_buffer_and_measured_shortfall() {
    for (source, download, ahead) in [
        (Some(8.0), Some(12.0), Some(10.0)),
        (None, Some(4.0), Some(10.0)),
        (Some(8.0), None, Some(10.0)),
        (Some(8.0), Some(4.0), None),
        (Some(f64::NAN), Some(4.0), Some(10.0)),
    ] {
        let mut policy = BufferingPolicy::new();
        for now in (0..=90_000).step_by(1000) {
            let mut input = sample(now);
            input.source_mbps = source;
            input.download_mbps = download;
            input.buffered_seconds = ahead;
            assert_eq!(policy.update(&input).parallel, 1);
        }
    }
}

/// The session that was blocked: one connection delivered 47 Mbps for a 21.7 Mbps film.
#[test]
fn a_single_connection_faster_than_the_film_is_never_joined_by_another() {
    let mut policy = BufferingPolicy::new();
    for now in (0..=600_000).step_by(1000) {
        let mut input = sample(now);
        input.source_mbps = Some(21.7);
        input.download_mbps = Some(47.0);
        input.buffered_seconds = Some(5.0 + (now % 20_000) as f64 / 1000.0);
        assert_eq!(policy.update(&input).parallel, 1, "{now}");
    }
}

/// A host that caps each connection below the film's rate: every added connection adds
/// throughput, so the policy climbs one at a time, and stops at the limit.
#[test]
fn climbs_one_connection_at_a_time_while_each_one_helps() {
    let per_connection = 6.0;
    let mut policy = BufferingPolicy::new();
    let mut parallel = 1;
    let mut seen = vec![1];
    for now in (0..=120_000).step_by(1000) {
        let mut input = sample(now);
        input.source_mbps = Some(20.0);
        input.download_mbps = Some(per_connection * parallel as f64);
        parallel = policy.update(&input).parallel;
        if seen.last() != Some(&parallel) {
            seen.push(parallel);
        }
    }
    assert_eq!(seen, [1, 2, 3, 4], "{seen:?}");
}

#[test]
fn failed_probe_waits_a_minute_before_retrying() {
    let mut policy = BufferingPolicy::new();
    for now in (0..=75_000).step_by(1000) {
        let expected = if (5_000..10_000).contains(&now) || (70_000..75_000).contains(&now) {
            2
        } else {
            1
        };
        assert_eq!(policy.update(&sample(now)).parallel, expected, "{now}");
    }
}

#[test]
fn comfortable_buffer_has_hysteresis_and_accounts_for_playback_speed() {
    let mut policy = BufferingPolicy::new();
    for (seconds, expected) in [(50., false), (60., true), (50., true), (39., false)] {
        let mut input = sample(0);
        input.buffered_seconds = Some(seconds);
        input.playback_speed = 2.;
        input.download_mbps = Some(24.);
        assert_eq!(policy.update(&input).comfortable, expected);
    }
}

#[test]
fn a_rate_limited_single_range_gets_help_before_a_network_dip() {
    let mut policy = BufferingPolicy::new();
    for (seconds, rate, expected) in [(30., 28., 1), (29., 12., 2), (35., 24., 2), (50., 24., 1)] {
        let mut input = sample(10_000);
        input.buffered_seconds = Some(seconds);
        input.source_mbps = Some(16.2);
        input.download_mbps = Some(rate);
        assert_eq!(policy.update(&input).parallel, expected);
    }
}

/// A 42.6 Mbps film whose heavy scenes outran a download that beat its average.
#[test]
fn a_draining_buffer_gets_a_second_connection_though_the_average_rate_suffices() {
    for (start, slope) in [(19.0, 0.4), (45.0, 0.4)] {
        let mut policy = BufferingPolicy::new();
        let helped = (0..=20u64).find(|second| {
            let mut input = sample(second * 1000);
            input.source_mbps = Some(42.6);
            input.download_mbps = Some(55.0);
            input.buffered_seconds = Some(start - slope * *second as f64);
            policy.update(&input).parallel == 2
        });
        assert_eq!(helped, Some(8), "from {start} s");
    }
}

#[test]
fn a_buffer_that_was_sought_away_or_settled_is_not_draining() {
    let run = |ahead: &dyn Fn(u64) -> f64| {
        let mut policy = BufferingPolicy::new();
        (0..=300u64)
            .map(|second| {
                let mut input = sample(second * 1000);
                input.download_mbps = Some(20.0);
                input.buffered_seconds = Some(ahead(second));
                policy.update(&input).parallel
            })
            .max()
    };
    // A seek empties the buffer at once and it fills again.
    assert_eq!(run(&|second| (second % 40) as f64 * 0.4), Some(1));
    // Two seconds of sway around a full buffer.
    assert_eq!(run(&|second| 15.0 + (second % 3) as f64), Some(1));
    // It fell for three seconds, then held.
    assert_eq!(run(&|second| 45.0 - second.min(3) as f64), Some(1));
    // Nothing was reported while it fell.
    let mut drain = Drain::default();
    assert!(!drain.observe(0, Some(45.0)));
    assert!(!drain.observe(15_000, Some(41.0)));
}

/// Two connections that download no more than one are one too many, however full the buffer.
#[test]
fn a_refill_that_does_not_help_is_given_back_for_a_minute() {
    let run = |alone: f64, joined: f64| {
        let mut policy = BufferingPolicy::new();
        let mut parallel = 1;
        (0..=60u64)
            .filter(|second| {
                let mut input = sample(second * 1000);
                input.source_mbps = Some(42.6);
                input.download_mbps = Some(if parallel == 1 { alone } else { joined });
                // Falls to 41.8 s and stays there.
                input.buffered_seconds = Some((45.0 - 0.4 * *second as f64).max(41.8));
                parallel = policy.update(&input).parallel;
                parallel == 2
            })
            .count()
    };
    assert_eq!(run(55.0, 55.0), 10);
    assert_eq!(run(55.0, 80.0), 53);
}

use proptest::prelude::*;

/// Mostly ordinary readings, with the ones no player should send.
fn reading(typical: std::ops::Range<f64>) -> impl Strategy<Value = f64> {
    prop_oneof![
        12 => typical,
        1 => Just(f64::NAN),
        1 => Just(f64::INFINITY),
        1 => Just(f64::NEG_INFINITY),
        1 => Just(-1.0),
        1 => Just(0.0),
        1 => any::<f64>(),
    ]
}

/// A step in time and a sample, leaning towards a starved transfer so that probes happen.
fn step() -> impl Strategy<Value = (u64, BufferingSample)> {
    let player = (
        prop::option::weighted(0.9, reading(0.0..60.0)),
        prop::option::weighted(0.95, prop_oneof![4 => Just(8.0), 1 => reading(1.0..30.0)]),
        prop::option::weighted(0.95, reading(1.0..30.0)),
        prop_oneof![6 => Just(1.0), 1 => reading(0.0..4.0)],
    );
    let flags = (
        prop::bool::weighted(0.95),
        prop::bool::weighted(0.15),
        prop::bool::weighted(0.05),
        prop::bool::weighted(0.05),
    );
    (0u64..8_000, player, flags).prop_map(
        |(wait, (buffered, source, download, speed), (demanded, buffering, paused, throttled))| {
            let sample = BufferingSample {
                now_ms: 0,
                buffered_seconds: buffered,
                source_mbps: source,
                download_mbps: download,
                transfer_demanded: demanded,
                buffering,
                paused,
                playback_speed: speed,
                throttled,
            };
            (wait, sample)
        },
    )
}

/// The download was measured as barely keeping up with the film.
fn falls_short(sample: &BufferingSample) -> bool {
    let demand = sample
        .source_mbps
        .map(|rate| rate * sample.playback_speed.max(0.25));
    let measured = |rate: &f64| rate.is_finite() && *rate > 0.0;
    sample.transfer_demanded
        && !sample.throttled
        && sample
            .download_mbps
            .filter(measured)
            .zip(demand.filter(measured))
            .is_some_and(|(rate, demand)| rate < demand * 1.1)
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Guards one connection being the default, and every extra one being earned and given
    /// back (f6c66f60b, 8c4a56996, 0e45388af).
    #[test]
    fn connections_are_added_only_while_they_help(
        start in prop_oneof![9 => Just(0u64), 1 => Just(u64::MAX - 100_000)],
        steps in prop::collection::vec(step(), 1..120),
    ) {
        let mut policy = BufferingPolicy::new();
        let mut now = start;
        // Whether a shortfall was measured since the buffer was last short or full enough.
        let mut refilling = false;
        let mut held: Vec<(u64, f64)> = Vec::new();
        for (index, (wait, mut sample)) in steps.into_iter().enumerate() {
            now = now.saturating_add(wait);
            sample.now_ms = now;
            let decision = policy.update(&sample);

            prop_assert!((1..=MAX_PARALLEL).contains(&decision.parallel), "{decision:?}");
            prop_assert!((60..=120).contains(&decision.target_ahead_seconds), "{decision:?}");

            let ahead = sample
                .buffered_seconds
                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
                .map(|seconds| seconds / sample.playback_speed.max(0.25));
            if !decision.comfortable || sample.paused || ahead.is_some_and(|s| s >= 50.0) {
                refilling = false;
            } else {
                let fell = held.iter().any(|(at, before)| {
                    now - at >= DRAIN_MS && ahead.is_some_and(|s| before - s >= DRAIN_SECONDS)
                });
                refilling |= falls_short(&sample)
                    || (fell && sample.transfer_demanded && !sample.throttled);
            }
            held.extend(ahead.map(|seconds| (now, seconds)));
            if decision.comfortable && !refilling {
                prop_assert_eq!(decision.parallel, 1, "comfortable at sample {}", index);
            }
            if index == 0 && !refilling {
                prop_assert_eq!(decision.parallel, 1, "first decision");
            }
            if sample.throttled {
                prop_assert!(decision.parallel <= 2, "throttled: {decision:?}");
            }
        }
    }
}
