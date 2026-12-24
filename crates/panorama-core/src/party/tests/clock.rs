use super::*;
use proptest::prelude::*;

#[test]
fn symmetric_delay_gives_exact_offset() {
    let mut clock = ClockSync::new();
    clock.record(1_000, 6_050, 1_100);
    assert_eq!(clock.offset_ms(), Some(5_000));
    assert_eq!(clock.host_now(2_000), Some(7_000));
}

#[test]
fn no_offset_before_a_sample() {
    assert_eq!(ClockSync::new().offset_ms(), None);
}

#[test]
fn lowest_rtt_sample_wins() {
    let mut clock = ClockSync::new();
    clock.record(0, 5_300 + 200, 400);
    clock.record(1_000, 6_010 + 20, 1_040);
    clock.record(2_000, 7_200 + 100, 2_200);
    assert_eq!(clock.offset_ms(), Some(5_010));
}

#[test]
fn keeps_only_last_eight() {
    let mut clock = ClockSync::new();
    clock.record(0, 1_000 + 5, 10);
    for i in 1..=8 {
        clock.record(i * 1_000, i * 1_000 + 2_000 + 50, i * 1_000 + 100);
    }
    assert_eq!(clock.offset_ms(), Some(2_000));
}

#[test]
fn stale_samples_are_dropped_after_gap() {
    let mut clock = ClockSync::new();
    assert!(!clock.note_local_time(0));
    clock.record(0, 5_050, 100);
    assert!(!clock.note_local_time(5_000));
    assert_eq!(clock.offset_ms(), Some(5_000));
    assert!(clock.note_local_time(10_001));
    assert_eq!(clock.offset_ms(), None);
}

/// A Mac's clock stops while it sleeps, so no gap shows, and the best samples are the old ones.
#[test]
fn a_clock_that_jumped_is_believed_at_once() {
    let mut clock = ClockSync::new();
    for sent in [0, 1_000, 2_000] {
        assert!(!clock.record(sent, sent + 5_010, sent + 20));
    }
    assert!(!clock.record(3_000, 8_400, 3_600), "a slow trip is no jump");
    assert_eq!(clock.offset_ms(), Some(5_000));
    // Asleep for a minute.
    assert!(clock.record(4_000, 69_100, 4_200));
    assert_eq!(clock.offset_ms(), Some(65_000));
    assert!(!clock.record(5_000, 70_010, 5_020));
    assert_eq!(clock.offset_ms(), Some(65_000));
}

fn time() -> impl Strategy<Value = i64> {
    prop_oneof![
        2 => any::<i64>(),
        1 => Just(i64::MIN),
        1 => Just(i64::MAX),
        2 => -20_000i64..20_000,
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Guards clock and timeline arithmetic against hostile times overflowing (5e992ac43).
    #[test]
    fn any_times_keep_the_clock_and_timeline_in_range(
        samples in proptest::collection::vec((time(), time(), time()), 0..20),
        local in time(),
        anchor in 0.0..86_400.0f64,
        anchor_ms in time(),
        playing in any::<bool>(),
        later in time(),
    ) {
        let mut clock = ClockSync::new();
        let mut kept = Vec::new();
        for &(sent, host, recv) in &samples {
            clock.note_local_time(sent);
            clock.record(sent, host, recv);
            if recv.saturating_sub(sent) >= 0 {
                // The offset lies between the two one-way differences.
                let (a, b) = (
                    i128::from(host) - i128::from(sent),
                    i128::from(host) - i128::from(recv),
                );
                let clamp = |v: i128| v.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
                kept.push((clamp(a.min(b)), clamp(a.max(b))));
            }
            if let Some(offset) = clock.offset_ms() {
                prop_assert!(
                    kept.iter().any(|&(low, high)| (low..=high).contains(&offset)),
                    "offset {} from no sample", offset
                );
            }
        }
        clock.host_now(local);
        let playback = PlaybackState {
            playing,
            anchor_position: anchor,
            anchor_host_ms: anchor_ms,
        };
        let here = playback.expected_at(later);
        prop_assert!(here.is_finite());
        prop_assert!(playback.expected_at(later.saturating_add(1_000)) >= here);
    }
}
