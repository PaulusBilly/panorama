//! Which animations keep a screen drawing, for finding frame loops that never stop.
//!
//! Set `PANORAMA_DEBUG_FRAMES=1` to print, once a second, how many frames each screen asked
//! for and which of its reasons were true. Off, it costs one cached lookup per frame.

use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
    time::Instant,
};

struct Tally {
    since: Instant,
    frames: BTreeMap<&'static str, u32>,
    reasons: BTreeMap<(&'static str, &'static str), u32>,
}

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PANORAMA_DEBUG_FRAMES").is_some())
}

/// Record one frame `screen` asked for, with each reason and whether it held.
pub fn note(screen: &'static str, reasons: &[(&'static str, bool)]) {
    if !enabled() {
        return;
    }
    static TALLY: OnceLock<Mutex<Tally>> = OnceLock::new();
    let tally = TALLY.get_or_init(|| {
        Mutex::new(Tally {
            since: Instant::now(),
            frames: BTreeMap::new(),
            reasons: BTreeMap::new(),
        })
    });
    let Ok(mut tally) = tally.lock() else { return };
    *tally.frames.entry(screen).or_default() += 1;
    for (name, held) in reasons {
        if *held {
            *tally.reasons.entry((screen, name)).or_default() += 1;
        }
    }
    if tally.since.elapsed().as_secs_f32() >= 1.0 {
        let frames: Vec<_> = tally
            .frames
            .iter()
            .map(|(s, n)| format!("{s}={n}"))
            .collect();
        let reasons: Vec<_> = tally
            .reasons
            .iter()
            .map(|((s, r), n)| format!("{s}.{r}={n}"))
            .collect();
        eprintln!("frames {} | {}", frames.join(" "), reasons.join(" "));
        tally.frames.clear();
        tally.reasons.clear();
        tally.since = Instant::now();
    }
}
