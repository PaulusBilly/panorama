//! Listening to a real file through the real libmpv: what it hears, and when.
#![cfg(any(windows, target_os = "macos"))]
use panorama_mpv::{Mpv, Player, PlayerEvent, PlayerOptions, SeekMode, SoundLevel, SoundProblem};
use std::{
    f64::consts::TAU,
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};

/// A frequency inside each band, lowest first.
const TONES: [f64; 8] = [150.0, 330.0, 530.0, 790.0, 1140.0, 1600.0, 2250.0, 3200.0];
const SECONDS: usize = 60;

/// The band sounding during the `slot`th half second: a fixed, unevenly repeating order.
fn band_at(slot: usize) -> usize {
    (slot * slot * 5 + slot * 3 + slot / 7) % TONES.len()
}

/// A minute of half-second tones, 48 kHz stereo.
fn film(directory: &Path) -> PathBuf {
    let rate = 48_000;
    let mut samples = Vec::with_capacity(rate * SECONDS * 4);
    for index in 0..rate * SECONDS {
        let tone = TONES[band_at(index / (rate / 2))];
        let value = (index as f64 / rate as f64 * tone * TAU).sin() * 8000.0;
        for _ in 0..2 {
            samples.extend((value as i16).to_le_bytes());
        }
    }
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + samples.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    for field in [16u32, 1 | 2 << 16, 48_000, 192_000, 4 | 16 << 16] {
        wav.extend(field.to_le_bytes());
    }
    wav.extend(b"data");
    wav.extend((samples.len() as u32).to_le_bytes());
    wav.extend(samples);
    let path = directory.join("tones.wav");
    std::fs::write(&path, wav).unwrap();
    path
}

fn player() -> Option<(Player, Receiver<PlayerEvent>)> {
    let Some(directory) = std::env::var_os("PANORAMA_LIBMPV_DIR") else {
        eprintln!("SKIPPED libmpv integration test: PANORAMA_LIBMPV_DIR is unset");
        return None;
    };
    let library = Mpv::load_library(Some(&PathBuf::from(directory))).unwrap();
    let extra = [("vo", "null"), ("ao", "null"), ("http-proxy", "")]
        .map(|(name, value)| (name.into(), value.into()));
    let mut player = library
        .create(PlayerOptions {
            wid: None,
            extra: extra.into(),
        })
        .unwrap();
    let events = player.events().unwrap();
    Some((player, events))
}

struct Heard {
    restarted: bool,
    levels: Vec<SoundLevel>,
    /// The player's own clock when the last of them arrived.
    clock: f64,
}

/// Sound from its next restart until `seconds` of it have been heard without a gap.
fn hear(events: &Receiver<PlayerEvent>, seconds: f64) -> Heard {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut heard = Heard {
        restarted: false,
        levels: Vec::new(),
        clock: 0.0,
    };
    loop {
        match events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("no sound heard in time")
        {
            PlayerEvent::TimePos(Some(time)) => heard.clock = time,
            PlayerEvent::Sound { restarted, levels } => {
                if restarted {
                    heard.restarted = true;
                    heard.levels.clear();
                }
                if heard.restarted {
                    heard.levels.extend(levels);
                }
                if heard.levels.len() as f64 * 0.05 >= seconds {
                    return heard;
                }
            }
            PlayerEvent::Error(error) => panic!("playback failed: {error}"),
            PlayerEvent::SoundUnavailable(problem) => panic!("can't listen: {problem:?}"),
            _ => {}
        }
    }
}

/// Every level lies where the film has that tone, and they follow on without a gap.
fn check(heard: &Heard) {
    let mut checked = 0;
    for pair in heard.levels.windows(2) {
        let step = pair[1].at - pair[0].at;
        assert!((step - 0.05).abs() < 1e-6, "a gap of {step}");
    }
    for level in &heard.levels {
        let slot = (level.at / 0.5) as usize;
        let inside = level.at - slot as f64 * 0.5;
        // Clear of where one tone gives way to the next.
        if !(0.05..0.40).contains(&inside) {
            continue;
        }
        let loudest = (0..8)
            .max_by(|a, b| level.bands[*a].total_cmp(&level.bands[*b]))
            .unwrap();
        assert_eq!(loudest, band_at(slot), "at {}", level.at);
        checked += 1;
    }
    assert!(checked > 20, "only {checked} levels checked");
}

#[test]
fn levels_carry_the_films_own_time_across_seeks_and_speed() {
    let directory = tempfile::tempdir().unwrap();
    let path = film(directory.path());
    let Some((player, events)) = player() else {
        return;
    };
    // Asked for before anything plays, it waits for the file.
    player.listen(true).unwrap();
    player.load(path.to_str().unwrap()).unwrap();
    let opening = hear(&events, 3.0);
    check(&opening);
    let last = opening.levels.last().unwrap().at;
    assert!(
        (-0.3..1.5).contains(&(last - opening.clock)),
        "heard {last} while playing {}",
        opening.clock
    );

    player.seek(31.3, SeekMode::Absolute).unwrap();
    player.set_property("speed", 1.05).unwrap();
    let after = hear(&events, 3.0);
    check(&after);
    let first = after.levels[0].at;
    assert!((30.0..=31.4).contains(&first), "restarted at {first}");

    player.seek(8.0, SeekMode::Absolute).unwrap();
    let back = hear(&events, 2.0);
    check(&back);
    assert!((7.0..=8.1).contains(&back.levels[0].at));

    player.listen(false).unwrap();
    // What was already on its way, then nothing, while the film plays on.
    let settle = Instant::now();
    let (mut late, mut clock) = (false, 0.0);
    while settle.elapsed() < Duration::from_secs(2) {
        match events.recv_timeout(Duration::from_millis(100)) {
            Ok(PlayerEvent::Sound { .. }) => late |= settle.elapsed() > Duration::from_secs(1),
            Ok(PlayerEvent::TimePos(Some(time))) => clock = time,
            _ => {}
        }
    }
    assert!(!late, "still listening after it was turned off");
    assert!(clock > 9.5, "playback stopped at {clock}");
}

#[test]
fn a_receiver_that_decodes_the_audio_is_left_alone() {
    let directory = tempfile::tempdir().unwrap();
    let path = film(directory.path());
    let Some((player, events)) = player() else {
        return;
    };
    player.set_property("audio-spdif", "ac3").unwrap();
    player.load(path.to_str().unwrap()).unwrap();
    player.listen(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut refused = false;
    loop {
        match events.recv_timeout(deadline - Instant::now()).unwrap() {
            PlayerEvent::SoundUnavailable(SoundProblem::Passthrough) => refused = true,
            PlayerEvent::Sound { .. } => panic!("listened to a passed-through stream"),
            PlayerEvent::TimePos(Some(time)) if time > 1.5 => break,
            _ => {}
        }
    }
    assert!(refused);
    // Turning passthrough off makes the audio ours to hear again.
    player.set_property("audio-spdif", "").unwrap();
    check(&hear(&events, 2.0));
}
