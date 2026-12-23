//! Whether the sound levels the app already takes from the film can say when someone speaks, well
//! enough to time a subtitle by. `plan OUT FILMS MINUTES`, then make-audio.py, then `judge OUT`.
use std::{env, fs, path::Path};

use subtitle_sync_bench::{
    film::{Line, Speech, TRANSLATED, film, srt, subtitle},
    random::Random,
    score::{Outcome, Truth, percentile, score},
    subtitle_sync::{Document, Micros, SpeechActivity, align_speech},
};

mod hearing;

const MIXES: [&str; 4] = ["quiet", "scored", "loud", "songs"];
/// Steps of 32 ms that Silero answers late by.
const SILERO_LATE: usize = 2;
/// Another film's subtitles tried on each mix, and each way of being out.
const TRIES: u64 = 10;

/// The chance of speech, every `step` seconds.
struct Heard {
    step: f64,
    chances: Vec<f32>,
}

impl Heard {
    fn activity(&self, minutes: f64) -> SpeechActivity {
        let until = (minutes * 60.0 / self.step) as usize;
        let heard = self.chances.iter().take(until).map(|p| Some(*p)).collect();
        SpeechActivity::new(Micros((self.step * 1e6) as i64), heard).expect("a valid track")
    }

    /// How late it answers: the delay at which it agrees best with who is speaking.
    fn late(&self, spoken: &[Speech]) -> f64 {
        let truth = perfect(spoken, self.step, self.chances.len()).chances;
        let agrees = |by: i64| -> f64 {
            let from = by.unsigned_abs() as usize;
            let (ours, theirs) = if by >= 0 {
                (&self.chances[from..], &truth[..truth.len() - from])
            } else {
                (&self.chances[..truth.len() - from], &truth[from..])
            };
            ours.iter()
                .zip(theirs)
                .map(|(a, b)| f64::from(a * (b - 0.5)))
                .sum()
        };
        let most = (-15..=15).max_by(|a, b| agrees(*a).total_cmp(&agrees(*b)));
        most.expect("a range") as f64 * self.step
    }

    /// The chance that a moment of speech scores above a moment without.
    fn telling(&self, spoken: &[Speech]) -> f64 {
        let truth = perfect(spoken, self.step, self.chances.len());
        let mut all: Vec<_> = self.chances.iter().zip(&truth.chances).collect();
        all.sort_by(|a, b| a.0.total_cmp(b.0));
        let (mut ranks, mut speech) = (0.0, 0.0);
        for (rank, (_, truth)) in all.iter().enumerate() {
            if **truth > 0.5 {
                ranks += rank as f64 + 1.0;
                speech += 1.0;
            }
        }
        (ranks - speech * (speech + 1.0) / 2.0) / (speech * (all.len() as f64 - speech))
    }
}

fn perfect(spoken: &[Speech], step: f64, len: usize) -> Heard {
    let mut chances = vec![0.0; len];
    for speech in spoken {
        let to = ((speech.end / step) as usize).min(len);
        chances[((speech.start / step) as usize).min(to)..to].fill(1.0);
    }
    Heard { step, chances }
}

fn spoken(path: &Path) -> Vec<Speech> {
    let text = fs::read_to_string(path).expect("run make-audio.py first");
    text.lines()
        .map(|line| {
            let (start, end) = line.split_once('\t').expect("two times");
            let secs = |text: &str| text.parse().expect("seconds");
            Speech {
                start: secs(start),
                end: secs(end),
            }
        })
        .collect()
}

/// Every printed frame's eight levels.
fn levels(path: &Path) -> Vec<[f32; 8]> {
    let mut frames: Vec<[f32; 8]> = Vec::new();
    for line in fs::read_to_string(path)
        .expect("run make-audio.py first")
        .lines()
    {
        if line.starts_with("frame:") {
            frames.push([-90.0; 8]);
        } else if let Some((key, value)) = line.split_once('=') {
            let channel = key.split('.').nth(2).and_then(|n| n.parse::<usize>().ok());
            let frame = frames.last_mut().expect("a frame first");
            if let (Some(channel), Ok(value)) = (channel, value.parse::<f32>()) {
                frame[channel - 1] = value.max(-90.0);
            }
        }
    }
    frames
}

/// A subtitle made for a release `rate` as fast that starts `offset` earlier.
fn written(random: &mut Random, spoken: &[Speech], rate: f64, offset: f64) -> (Document, Truth) {
    let lines: Vec<(Line, f64)> = subtitle(random, spoken, TRANSLATED)
        .into_iter()
        .map(|line| {
            let belongs = line.start;
            let back = |at: f64| (at - offset) / rate;
            (
                Line {
                    start: back(line.start),
                    end: back(line.end),
                    ..line
                },
                belongs,
            )
        })
        .filter(|(line, _)| line.start > 0.0)
        .collect();
    let truth = Truth {
        starts: lines.iter().map(|(_, belongs)| Some(*belongs)).collect(),
        stretches: vec![0; lines.len()],
        wrong_film: false,
    };
    let lines: Vec<Line> = lines.into_iter().map(|(line, _)| line).collect();
    (
        Document::parse(srt(&lines)).expect("a valid subtitle"),
        truth,
    )
}

#[derive(Default)]
struct Tally {
    repaired: usize,
    out: usize,
    moved_right: usize,
    right: usize,
    harmful: usize,
    moved_wrong: usize,
    wrong: usize,
    errors: Vec<f64>,
}

impl Tally {
    fn add(&mut self, activity: &SpeechActivity, spoken: &[Speech], seed: u64) {
        let mut random = Random::new(seed);
        let sign = random.sign();
        for (rate, offset) in [(1.0, 0.0), (1.0, 3.0 * sign), (24.0 / 25.0, 1.0)] {
            let (document, truth) = written(&mut random, spoken, rate, offset);
            let verdict = align_speech(activity, document.track(), &|| false);
            let scored = score(&truth, &document, &verdict);
            self.harmful += usize::from(scored.outcome == Outcome::Harmful);
            let moved = !matches!(scored.outcome, Outcome::Abstained | Outcome::Untouched);
            if rate == 1.0 && offset == 0.0 {
                self.right += 1;
                self.moved_right += usize::from(moved);
            } else {
                self.out += 1;
                if scored.outcome == Outcome::Repaired {
                    self.repaired += 1;
                    self.errors.extend(scored.errors);
                }
            }
        }
        let minutes = spoken.last().expect("a film with lines").end / 60.0;
        let other = film(&mut random, minutes + 2.0);
        let (document, mut truth) = written(&mut random, &other, 1.0, 0.0);
        truth.wrong_film = true;
        let verdict = align_speech(activity, document.track(), &|| false);
        self.wrong += 1;
        self.moved_wrong +=
            usize::from(score(&truth, &document, &verdict).outcome == Outcome::Harmful);
    }

    fn print(&self, name: &str) {
        println!(
            "| {name} | {} of {} | {} of {} | {} of {} | {} | {:.0} |",
            self.repaired,
            self.out,
            self.moved_right,
            self.right,
            self.moved_wrong,
            self.wrong,
            self.harmful,
            percentile(&self.errors, 0.95) * 1e3
        );
    }
}

fn judge(out: &Path) {
    let films = (0..).take_while(|n| out.join(format!("spoken-{n}.tsv")).exists());
    let films: Vec<_> = films
        .map(|n| spoken(&out.join(format!("spoken-{n}.tsv"))))
        .collect();
    let mut heard: Vec<(&str, &str, usize, Heard)> = Vec::new();
    for mix in MIXES {
        for (n, spoken) in films.iter().enumerate() {
            let frames = levels(&out.join(format!("{mix}-{n}.levels")));
            heard.push((mix, "truth", n, perfect(spoken, 0.05, frames.len())));
            let text = fs::read_to_string(out.join(format!("{mix}-{n}.silero"))).expect("silero");
            let chances = text
                .lines()
                .map(|line| line.parse().expect("a chance"))
                .collect();
            let silero = Heard {
                step: 0.032,
                chances,
            };
            // It answers a little after the fact. The delay is a constant to take off.
            let chances = silero.chances[SILERO_LATE..].to_vec();
            heard.push((mix, "Silero", n, silero));
            heard.push((
                mix,
                "Silero, on time",
                n,
                Heard {
                    step: 0.032,
                    chances,
                },
            ));
            for (name, estimate) in hearing::ESTIMATES {
                let chances = estimate(&frames);
                heard.push((
                    mix,
                    name,
                    n,
                    Heard {
                        step: 0.05,
                        chances,
                    },
                ));
            }
        }
    }
    let mut names = vec!["truth", "Silero", "Silero, on time"];
    names.extend(hearing::ESTIMATES.iter().map(|(name, _)| *name));
    println!(
        "## Telling speech from the rest, 0.5 is a guess\n\n| | {} |",
        MIXES.join(" | ")
    );
    println!("|---|---:|---:|---:|---:|");
    for name in &names[1..] {
        let row = MIXES.map(|mix| {
            let of: Vec<f64> = heard
                .iter()
                .filter(|h| h.0 == mix && h.1 == *name)
                .map(|h| h.3.telling(&films[h.2]))
                .collect();
            format!("{:.2}", of.iter().sum::<f64>() / of.len() as f64)
        });
        println!("| {name} | {} |", row.join(" | "));
    }
    println!(
        "\n## How late it answers, ms, each film\n\n| | {} |",
        MIXES.join(" | ")
    );
    println!("|---|---:|---:|---:|---:|");
    for name in &names[1..] {
        let row = MIXES.map(|mix| {
            let of = heard.iter().filter(|h| h.0 == mix && h.1 == *name);
            let of = of.map(|h| format!("{:.0}", h.3.late(&films[h.2]) * 1e3));
            of.collect::<Vec<_>>().join(", ")
        });
        println!("| {name} | {} |", row.join(" | "));
    }
    for minutes in [6.0, 10.0, 15.0, 25.0] {
        println!("\n## First {minutes} minutes heard\n");
        println!("| | Repaired | Right ones moved | Wrong film moved | Harmful | Error p95, ms |");
        println!("|---|---:|---:|---:|---:|---:|");
        for name in &names {
            for mix in MIXES {
                let mut tally = Tally::default();
                for (_, _, n, heard) in heard.iter().filter(|h| h.0 == mix && h.1 == *name) {
                    let activity = heard.activity(minutes);
                    for seed in 0..TRIES {
                        tally.add(&activity, &films[*n], 1_000 * *n as u64 + seed);
                    }
                }
                tally.print(&format!("{name}, {mix}"));
                if *name == "truth" {
                    break;
                }
            }
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["plan", out, films, minutes] => {
            for n in 0..films.parse().expect("a number of films") {
                let minutes = minutes.parse().expect("minutes");
                let lines = film(&mut Random::new(7_700 + n), minutes);
                let lines: Vec<_> = lines
                    .iter()
                    .map(|s| format!("{:.3}\t{:.3}", s.start, s.end))
                    .collect();
                fs::write(
                    Path::new(out).join(format!("plan-{n}.tsv")),
                    lines.join("\n"),
                )
                .expect("OUT exists");
            }
        }
        ["judge", out] => judge(Path::new(out)),
        _ => panic!("plan OUT FILMS MINUTES, or judge OUT"),
    }
}
