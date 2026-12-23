//! Reads the pairs `make-audio.py` left and runs both matchers over them, as a party would:
//! both copies play from the same time, a quarter of a second at a go.
mod chroma;

#[allow(dead_code)]
mod party;

use party::{
    Pair, SoundMatch,
    sound::{SOUND_BANDS, SoundBatch, SoundFrame},
};
use std::{collections::BTreeMap, fs, path::Path, time::Instant};

/// Beyond this a match is a false one: people would hear it.
const FALSE_FROM: f64 = 0.25;

#[derive(serde::Deserialize)]
struct Case {
    scenario: String,
    host: String,
    guest: String,
    /// The right offset, or `None` where no one offset is right.
    offset: Option<f64>,
}

#[derive(Clone, Debug)]
struct Run {
    matched: Option<(f64, f64)>,
    end: &'static str,
    print_ms: f64,
    match_ms: f64,
    bytes: usize,
    seconds: f64,
}

/// The levels ffmpeg printed through the app's own filter chain.
fn levels(path: &Path) -> Vec<SoundFrame> {
    let text = fs::read_to_string(path).unwrap();
    let mut frames = Vec::new();
    let mut at = 0.0;
    let mut bands = [f32::NEG_INFINITY; SOUND_BANDS];
    for line in text.lines() {
        if let Some((_, pts)) = line.split_once("pts:") {
            at = pts
                .split_whitespace()
                .next()
                .unwrap()
                .parse::<f64>()
                .unwrap()
                / 8_000.0;
        } else if let Some(rest) = line.strip_prefix("lavfi.astats.") {
            let (band, rest) = rest.split_once('.').unwrap();
            let band: usize = band.parse().unwrap();
            bands[band - 1] = rest.split_once('=').unwrap().1.parse().unwrap();
            if band == SOUND_BANDS {
                frames.push(SoundFrame { at, bands });
            }
        }
    }
    frames
}

fn samples(path: &Path) -> Vec<i16> {
    let bytes = fs::read(path).unwrap();
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair))
        .collect()
}

fn current(host: &[SoundFrame], guest: &[SoundFrame]) -> Run {
    let mut pair = Pair::default();
    let mut run = blank(host.len().min(guest.len()) as f64 * 0.05);
    let started = Instant::now();
    let mut last = SoundMatch::Listening;
    for (index, (ours, theirs)) in host.chunks(5).zip(guest.chunks(5)).enumerate() {
        let batch = |frames: &[SoundFrame]| SoundBatch {
            restarted: index == 0,
            frames: frames.to_vec(),
        };
        if let Some(print) = pair.host(&batch(ours)) {
            let mut line = serde_json::to_value(&print).unwrap();
            line["t"] = "sound".into();
            run.bytes += line.to_string().len() + 1;
        }
        last = pair.guest(&batch(theirs));
        if let (SoundMatch::Matched(offset), None) = (last, run.matched) {
            run.matched = Some(((index + 1) as f64 * 0.25, offset.seconds()));
        }
    }
    run.match_ms = started.elapsed().as_secs_f64() * 1e3;
    run.end = match last {
        SoundMatch::Matched(_) | SoundMatch::Checking(_) => "matched",
        SoundMatch::Likely(_) => "likely",
        SoundMatch::DifferentCut => "different cut",
        SoundMatch::NoMatch => "no match",
        _ => "listening",
    };
    run
}

fn blank(seconds: f64) -> Run {
    Run {
        matched: None,
        end: "",
        print_ms: 0.0,
        match_ms: 0.0,
        bytes: 0,
        seconds,
    }
}

fn chromaprint(host: &[i16], guest: &[i16], phases: usize, close: f64) -> Run {
    use chroma::{Aligner, Printer, RATE, State};
    let mut host_printer = Printer::new();
    let every = host_printer.every();
    // A later phase starts later in the copy, so its prints lie a fraction further on.
    let shift =
        |phase: usize| (every * RATE as f64 * phase as f64 / phases as f64).round() as usize;
    let mut printers: Vec<Printer> = (0..phases).map(|_| Printer::new()).collect();
    let mut aligner = Aligner::new(every, phases, close);
    let mut run = blank(host.len().min(guest.len()) as f64 / RATE as f64);
    let quarter = RATE / 4;
    let (mut pending, mut at) = (Vec::new(), 0);
    while at + quarter <= host.len().min(guest.len()) {
        let started = Instant::now();
        pending.extend(host_printer.feed(&host[at..at + quarter]));
        for (phase, printer) in printers.iter_mut().enumerate() {
            let from = at.max(shift(phase));
            if from < at + quarter {
                let prints = printer.feed(&guest[from..at + quarter]);
                aligner.hear(phase, &prints);
            }
        }
        run.print_ms += started.elapsed().as_secs_f64() * 1e3;
        // Sent as often as the app sends its own, two seconds at a time, in the same line.
        if pending.len() >= 16 {
            let hex: String = pending.iter().map(|print| format!("{print:08x}")).collect();
            let line = format!(
                r#"{{"prints":"{hex}","restarted":false,"start":{},"t":"sound"}}"#,
                (at as f64 / RATE as f64 / every) as u32
            );
            run.bytes += line.len() + 1;
            let started = Instant::now();
            aligner.host(&pending);
            run.match_ms += started.elapsed().as_secs_f64() * 1e3;
            pending.clear();
        }
        at += quarter;
        if let (State::Matched(offset), None) = (aligner.state(), run.matched) {
            run.matched = Some((at as f64 / RATE as f64, offset));
        }
    }
    run.end = match aligner.state() {
        State::Matched(_) => "matched",
        State::DifferentCut => "different cut",
        State::NoMatch => "no match",
        State::Listening => "listening",
    };
    run
}

#[derive(Default)]
struct Tally {
    runs: usize,
    right: usize,
    wrong: usize,
    ends: BTreeMap<&'static str, usize>,
    errors: Vec<f64>,
    times: Vec<f64>,
}

fn middle(values: &mut [f64]) -> String {
    values.sort_unstable_by(f64::total_cmp);
    values
        .get(values.len() / 2)
        .map_or("-".into(), |value| format!("{value:.0}"))
}

fn main() {
    let folder = std::env::args()
        .nth(1)
        .expect("the folder make-audio.py wrote");
    let folder = Path::new(&folder);
    let cases: Vec<Case> =
        serde_json::from_str(&fs::read_to_string(folder.join("cases.json")).unwrap()).unwrap();
    let names = ["current", "chroma x1", "chroma x4", "chroma x4 .31"];
    let mut tallies: BTreeMap<(String, usize), Tally> = BTreeMap::new();
    let mut order = Vec::new();
    let mut cost: Vec<(f64, f64, usize, f64)> = vec![(0.0, 0.0, 0, 0.0); names.len()];
    for case in &cases {
        let read = |name: &str| {
            (
                levels(&folder.join(format!("{name}.levels"))),
                samples(&folder.join(format!("{name}.s16"))),
            )
        };
        let (host, guest) = (read(&case.host), read(&case.guest));
        let runs = [
            current(&host.0, &guest.0),
            chromaprint(&host.1, &guest.1, 1, 0.25),
            chromaprint(&host.1, &guest.1, 4, 0.25),
            chromaprint(&host.1, &guest.1, 4, 0.31),
        ];
        if !order.contains(&case.scenario) {
            order.push(case.scenario.clone());
        }
        for (index, run) in runs.iter().enumerate() {
            let tally = tallies.entry((case.scenario.clone(), index)).or_default();
            tally.runs += 1;
            *tally.ends.entry(run.end).or_default() += 1;
            if let Some((time, offset)) = run.matched {
                let error = case.offset.map(|right| (offset - right).abs());
                match error {
                    Some(error) if error <= FALSE_FROM => {
                        tally.right += 1;
                        tally.errors.push(error * 1e3);
                        tally.times.push(time);
                    }
                    _ => {
                        tally.wrong += 1;
                        eprintln!(
                            "FALSE {} {} {}: {offset:.3} at {time:.0} s, right {:?}",
                            names[index], case.scenario, case.guest, case.offset
                        );
                    }
                }
            }
            let total = &mut cost[index];
            total.0 += run.print_ms;
            total.1 += run.match_ms;
            total.2 += run.bytes;
            total.3 += run.seconds;
        }
    }
    println!(
        "| Scenario | Matcher | Runs | False | Right | Error ms, median / worst | Time to match s, median / worst | Ended |"
    );
    println!("|---|---|---:|---:|---:|---|---|---|");
    for scenario in order {
        for (index, name) in names.iter().enumerate() {
            let tally = tallies.get_mut(&(scenario.clone(), index)).unwrap();
            let worst = |values: &[f64]| {
                (!values.is_empty())
                    .then(|| values.iter().copied().fold(0.0, f64::max))
                    .map_or("-".into(), |value| format!("{value:.0}"))
            };
            let ends: Vec<String> = tally
                .ends
                .iter()
                .map(|(end, count)| format!("{count} {end}"))
                .collect();
            println!(
                "| {scenario} | {name} | {} | {} | {} | {} / {} | {} / {} | {} |",
                tally.runs,
                tally.wrong,
                tally.right,
                middle(&mut tally.errors),
                worst(&tally.errors),
                middle(&mut tally.times),
                worst(&tally.times),
                ends.join(", "),
            );
        }
    }
    println!(
        "\n| Matcher | Fingerprint CPU ms / min, host + guest | Matching CPU ms / min | Wire bytes / min |"
    );
    println!("|---|---:|---:|---:|");
    for (name, (print, matching, bytes, seconds)) in names.iter().zip(cost) {
        let minutes = seconds / 60.0;
        println!(
            "| {name} | {:.1} | {:.1} | {:.0} |",
            print / minutes,
            matching / minutes,
            bytes as f64 / minutes
        );
    }
}
