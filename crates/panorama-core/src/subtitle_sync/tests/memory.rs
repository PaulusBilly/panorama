use crate::subtitle_sync::*;

fn map(late: i64) -> TimingMap {
    TimingMap::global(Rate::ONE, Micros(-late)).unwrap()
}

fn key(film: u8, subtitle: u8) -> RepairKey {
    RepairKey::new([film; 32], [subtitle; 32])
}

#[test]
fn a_repair_is_only_found_for_the_same_film_subtitle_and_comparison() {
    let mut repairs = Repairs::default();
    repairs.confirm(key(1, 1), map(5));
    assert_eq!(repairs.unasked(key(1, 1)), Some(map(5)));
    assert_eq!(repairs.unasked(key(1, 2)), None, "other bytes");
    assert_eq!(repairs.unasked(key(2, 1)), None, "another file");
    let newer = RepairKey {
        version: ALGO_VERSION + 1,
        ..key(1, 1)
    };
    assert_eq!(repairs.unasked(newer), None, "another comparison");
    assert_eq!(repairs.asked(newer), None);
}

#[test]
fn a_declined_repair_waits_until_the_viewer_asks_again() {
    let mut repairs = Repairs::default();
    repairs.confirm(key(1, 1), map(5));
    repairs.decline(key(1, 1));
    assert_eq!(repairs.unasked(key(1, 1)), None);
    assert_eq!(repairs.asked(key(1, 1)), Some(map(5)));
    repairs.confirm(key(1, 1), map(5));
    assert_eq!(repairs.unasked(key(1, 1)), Some(map(5)));
}

#[test]
fn the_repair_used_longest_ago_makes_room() {
    let mut repairs = Repairs::default();
    for film in 0..64 {
        repairs.confirm(key(film, 1), map(i64::from(film)));
    }
    assert!(repairs.asked(key(0, 1)).is_some());
    repairs.confirm(key(64, 1), map(64));
    assert!(repairs.asked(key(0, 1)).is_some(), "used since");
    assert_eq!(repairs.asked(key(1, 1)), None);
    assert!(repairs.asked(key(64, 1)).is_some());
}
