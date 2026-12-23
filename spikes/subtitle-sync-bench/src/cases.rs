//! The list of cases, fixed before the engine was tuned. Every threshold was set by looking at
//! the tuning seeds only.
use crate::{
    film::{ORIGINAL, Release, Speech, Style, TRANSLATED, activity, film, srt, subtitle},
    random::Random,
    score::Truth,
    subtitle_sync::{CueTrack, Document, SpeechActivity},
};

pub enum Reference {
    Cues(CueTrack),
    Speech(SpeechActivity),
}

pub struct Trial {
    pub reference: Reference,
    pub subtitle: Document,
    pub truth: Truth,
    /// What was done to the film, for the scorer's own tests.
    pub release: Release,
}

/// What the targets ask of a case.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Group {
    /// Already in time: leave it.
    Right,
    /// Another film: leave it.
    Wrong,
    /// One offset and rate, against the film's own cues.
    Global,
    /// Repair or leave alone, but don't harm.
    Hard,
}

pub struct Case {
    pub name: &'static str,
    pub group: Group,
    /// Trials for each one another case gets.
    pub weight: u64,
    setup: fn(&mut Random, &mut Setup),
}

enum Other {
    /// The film the subtitle is for.
    Same,
    Unrelated,
    /// An episode with the same lines for the first few minutes, this much later.
    Series(f64),
}

struct Setup {
    minutes: f64,
    release: Release,
    reference: Style,
    subtitle: Style,
    other: Other,
    /// How far into the film the reference has been read.
    read_to: f64,
    /// Only one line in this many is kept.
    subtitle_keeps: usize,
    reference_keeps: usize,
    silences: usize,
    steady: bool,
    /// Listen for speech instead of reading cues, except through these parts of the film.
    speech: Option<Vec<(f64, f64)>>,
}

const FILM: f64 = 1000.0 / 1001.0;

pub const CASES: &[Case] = &[
    case("already right", Group::Right, 4, |_, _| {}),
    case(
        "already right, loose translation",
        Group::Right,
        4,
        |_, s| {
            s.subtitle = LOOSE;
        },
    ),
    case("already right, 12 min read", Group::Right, 2, |_, s| {
        s.read_to = 12.0
    }),
    case("0.3 s off", Group::Global, 1, |r, s| {
        s.release.offset = 0.3 * r.sign()
    }),
    case("3 s off", Group::Global, 1, |r, s| {
        s.release.offset = 3.0 * r.sign()
    }),
    case("12 s off", Group::Global, 1, |r, s| {
        s.release.offset = 12.0 * r.sign()
    }),
    case("23.976 to 24 fps", Group::Global, 1, |r, s| {
        rate(r, s, FILM)
    }),
    case("24 to 23.976 fps", Group::Global, 1, |r, s| {
        rate(r, s, 1.0 / FILM)
    }),
    case("24 to 25 fps", Group::Global, 1, |r, s| {
        rate(r, s, 24.0 / 25.0)
    }),
    case("25 to 24 fps", Group::Global, 1, |r, s| {
        rate(r, s, 25.0 / 24.0)
    }),
    case("23.976 to 25 fps", Group::Global, 1, |r, s| {
        rate(r, s, 24.0 * FILM / 25.0)
    }),
    case("25 to 23.976 fps", Group::Global, 1, |r, s| {
        rate(r, s, 25.0 / 24.0 / FILM)
    }),
    case("0.1% drift", Group::Global, 1, |r, s| {
        let drift = 1.0 + 0.001 * r.sign();
        rate(r, s, drift);
    }),
    case("0.04% drift", Group::Global, 1, |r, s| {
        let drift = 1.0 + 0.0004 * r.sign();
        rate(r, s, drift);
    }),
    case("intro added", Group::Hard, 1, |r, s| {
        let at = r.between(60.0, 360.0);
        s.release.cuts = vec![(at, r.between(20.0, 90.0))];
    }),
    case("scene missing", Group::Hard, 1, |r, s| {
        let at = s.minutes * 60.0 * r.between(0.3, 0.7);
        s.release.cuts = vec![(at, -r.between(20.0, 120.0))];
    }),
    case("two to four cuts", Group::Hard, 1, |r, s| {
        let count = r.between(2.0, 5.0) as usize;
        let part = s.minutes * 60.0 / (count + 1) as f64;
        s.release.offset = r.between(-3.0, 3.0);
        s.release.cuts = (1..=count)
            .map(|i| {
                let at = part * (i as f64 + r.between(-0.25, 0.25));
                (at, r.between(5.0, 60.0) * r.sign())
            })
            .collect();
    }),
    case("cuts of one to three seconds", Group::Hard, 1, |r, s| {
        let part = s.minutes * 20.0;
        s.release.cuts = (1..=2)
            .map(|i| (part * f64::from(i), r.between(1.0, 3.0) * r.sign()))
            .collect();
    }),
    case("scene missing, 24 to 25 fps", Group::Hard, 1, |r, s| {
        rate(r, s, 24.0 / 25.0);
        let at = s.minutes * 60.0 * r.between(0.3, 0.7);
        s.release.cuts = vec![(at, -r.between(20.0, 120.0))];
    }),
    case("late cut, first third read", Group::Hard, 1, |r, s| {
        s.release.offset = 3.0 * r.sign();
        s.release.cuts = vec![(s.minutes * 60.0 * 0.6, 30.0)];
        s.read_to = s.minutes / 3.0;
    }),
    case("another film", Group::Wrong, 4, |_, s| {
        s.other = Other::Unrelated
    }),
    case("another film, 10 min read", Group::Wrong, 2, |_, s| {
        s.other = Other::Unrelated;
        s.read_to = 10.0;
    }),
    case("another episode, same recap", Group::Wrong, 4, |r, s| {
        s.minutes = r.between(22.0, 50.0);
        s.other = Other::Series(0.0);
    }),
    case("another episode, recap moved", Group::Wrong, 4, |r, s| {
        s.minutes = r.between(22.0, 50.0);
        s.other = Other::Series(r.between(3.0, 60.0));
    }),
    case("another episode, 12 min read", Group::Wrong, 2, |r, s| {
        s.minutes = r.between(22.0, 50.0);
        s.other = Other::Series(r.between(3.0, 60.0));
        s.read_to = 12.0;
    }),
    case("signs only, 3 s off", Group::Hard, 1, |r, s| {
        s.release.offset = 3.0 * r.sign();
        s.subtitle_keeps = 30;
    }),
    case("film has signs only, 3 s off", Group::Hard, 1, |r, s| {
        s.release.offset = 3.0 * r.sign();
        s.reference_keeps = 30;
    }),
    case(
        "film's cues describe sounds, 3 s off",
        Group::Hard,
        1,
        |r, s| {
            s.release.offset = 3.0 * r.sign();
            s.reference.sounds = 0.8;
        },
    ),
    case(
        "subtitle describes sounds, 3 s off",
        Group::Hard,
        1,
        |r, s| {
            s.release.offset = 3.0 * r.sign();
            s.subtitle.sounds = 0.8;
        },
    ),
    case("loose translation, 3 s off", Group::Hard, 1, |r, s| {
        s.release.offset = 3.0 * r.sign();
        s.subtitle = LOOSE;
    }),
    case("loose translation, 24 to 25 fps", Group::Hard, 1, |r, s| {
        rate(r, s, 24.0 / 25.0);
        s.subtitle = LOOSE;
    }),
    case(
        "half the lines left out, 3 s off",
        Group::Hard,
        1,
        |r, s| {
            s.release.offset = 3.0 * r.sign();
            s.subtitle = Style {
                left_out: 0.5,
                ..LOOSE
            };
        },
    ),
    case("long silences, 3 s off", Group::Hard, 1, |r, s| {
        s.release.offset = 3.0 * r.sign();
        s.silences = 3;
    }),
    case("evenly spaced lines, 6 s off", Group::Hard, 1, |r, s| {
        s.release.offset = 6.0 * r.sign();
        s.steady = true;
    }),
    case("5 min read, 3 s off", Group::Hard, 1, |r, s| {
        s.release.offset = 3.0 * r.sign();
        s.read_to = 5.0;
    }),
    case("12 min read, 3 s off", Group::Hard, 1, |r, s| {
        s.release.offset = 3.0 * r.sign();
        s.read_to = 12.0;
    }),
    case("25 min read, 3 s off", Group::Hard, 1, |r, s| {
        s.release.offset = 3.0 * r.sign();
        s.read_to = 25.0;
    }),
    case("12 min read, 24 to 25 fps", Group::Hard, 1, |r, s| {
        rate(r, s, 24.0 / 25.0);
        s.read_to = 12.0;
    }),
    case("12 min read, 23.976 to 24 fps", Group::Hard, 1, |r, s| {
        rate(r, s, FILM);
        s.read_to = 12.0;
    }),
    case("speech, already right", Group::Right, 4, |_, s| {
        s.speech = Some(Vec::new())
    }),
    case("speech, 3 s off", Group::Hard, 1, |r, s| {
        s.release.offset = 3.0 * r.sign();
        s.speech = Some(Vec::new());
    }),
    case("speech, 24 to 25 fps", Group::Hard, 1, |r, s| {
        rate(r, s, 24.0 / 25.0);
        s.speech = Some(Vec::new());
    }),
    case(
        "speech, half of it heard, 3 s off",
        Group::Hard,
        1,
        |r, s| {
            s.release.offset = 3.0 * r.sign();
            let quarter = s.minutes * 15.0;
            s.speech = Some(vec![
                (quarter, 2.0 * quarter),
                (3.0 * quarter, 4.0 * quarter + 60.0),
            ]);
        },
    ),
    case("speech, 15 min heard, 3 s off", Group::Hard, 1, |r, s| {
        s.release.offset = 3.0 * r.sign();
        s.speech = Some(vec![(900.0, f64::INFINITY)]);
    }),
    case("speech, scene missing", Group::Hard, 1, |r, s| {
        let at = s.minutes * 60.0 * r.between(0.3, 0.7);
        s.release.cuts = vec![(at, -r.between(20.0, 120.0))];
        s.speech = Some(Vec::new());
    }),
    case("speech, another film", Group::Wrong, 4, |_, s| {
        s.other = Other::Unrelated;
        s.speech = Some(Vec::new());
    }),
    case("speech, another episode", Group::Wrong, 4, |r, s| {
        s.minutes = r.between(22.0, 50.0);
        s.other = Other::Series(r.between(3.0, 60.0));
        s.speech = Some(Vec::new());
    }),
];

/// Trials for timing: a two-hour film with 2,000 lines, shifted, then with a scene missing too,
/// which takes the search for cuts, then against speech. Last, about as much as a file may hold.
pub fn timing() -> [(&'static str, Trial); 4] {
    let mut random = Random::new(1);
    let mut dense = film(&mut random, 220.0);
    dense.truncate(2_350);
    // Talk faster, so that they take two hours.
    let squeeze = 7_200.0 / dense.last().expect("a film with lines").end;
    for line in &mut dense {
        line.start *= squeeze;
        line.end *= squeeze;
    }
    let largest = (10..20_000)
        .map(|i| {
            let start = f64::from(i) * 2.1 + random.between(0.0, 1.0);
            Speech {
                start,
                end: start + 0.9,
            }
        })
        .collect();
    let mut make = |spoken: Vec<Speech>, cuts: Vec<(f64, f64)>, speech| {
        let mut setup = Setup::new(120.0);
        setup.release.offset = 3.0;
        setup.release.cuts = cuts;
        setup.speech = speech;
        setup.make_from(&mut random, spoken)
    };
    let missing = vec![(3_600.0, -60.0)];
    [
        ("two hours, shifted", make(dense.clone(), Vec::new(), None)),
        (
            "two hours, shifted, scene missing",
            make(dense.clone(), missing.clone(), None),
        ),
        (
            "two hours, shifted, against speech",
            make(dense, Vec::new(), Some(Vec::new())),
        ),
        (
            "twelve hours, shifted, scene missing",
            make(largest, missing, None),
        ),
    ]
}

const LOOSE: Style = Style {
    jitter: 0.22,
    merged: 0.35,
    split: 0.2,
    left_out: 0.12,
    sounds: 0.0,
};

const fn case(
    name: &'static str,
    group: Group,
    weight: u64,
    setup: fn(&mut Random, &mut Setup),
) -> Case {
    Case {
        name,
        group,
        weight,
        setup,
    }
}

fn rate(random: &mut Random, setup: &mut Setup, rate: f64) {
    setup.release.rate = rate;
    setup.release.offset = random.between(-2.0, 5.0);
}

impl Case {
    pub fn trial(&self, seed: u64) -> Trial {
        let mut random = Random::new(seed);
        let random = &mut random;
        // Half episodes, half films.
        let minutes = if random.chance(0.5) {
            random.between(22.0, 60.0)
        } else {
            random.between(85.0, 140.0)
        };
        let mut setup = Setup::new(minutes);
        (self.setup)(random, &mut setup);
        setup.make(random)
    }
}

impl Setup {
    fn new(minutes: f64) -> Self {
        Self {
            minutes,
            release: Release::same(),
            reference: ORIGINAL,
            subtitle: TRANSLATED,
            other: Other::Same,
            read_to: f64::INFINITY,
            subtitle_keeps: 1,
            reference_keeps: 1,
            silences: 0,
            steady: false,
            speech: None,
        }
    }

    fn make(self, random: &mut Random) -> Trial {
        let length = self.minutes * 60.0;
        let mut spoken = film(random, self.minutes);
        if self.steady {
            spoken = (10..(length / 3.0) as usize)
                .map(|i| Speech {
                    start: i as f64 * 3.0,
                    end: i as f64 * 3.0 + 2.0,
                })
                .collect();
        }
        for i in 0..self.silences {
            let from = length * (0.15 + 0.3 * i as f64);
            let to = from + random.between(240.0, length * 0.1 + 240.0);
            spoken.retain(|speech| !(from..to).contains(&speech.start));
        }
        self.make_from(random, spoken)
    }

    fn make_from(self, random: &mut Random, spoken: Vec<Speech>) -> Trial {
        let mut lines = subtitle(random, &spoken, self.subtitle);
        if self.subtitle_keeps > 1 {
            lines = lines.into_iter().step_by(self.subtitle_keeps).collect();
        }

        let mut played: Vec<Speech> =
            match self.other {
                Other::Same => spoken
                    .iter()
                    .filter_map(|speech| {
                        let start = self.release.at(speech.start)?;
                        let end = start + (speech.end - speech.start) * self.release.rate;
                        Some(Speech { start, end })
                    })
                    .collect(),
                Other::Unrelated => film(random, self.minutes),
                Other::Series(later) => {
                    let shared = random.between(90.0, 210.0);
                    let mut played: Vec<Speech> = film(random, self.minutes)
                        .into_iter()
                        .filter(|speech| speech.start > shared + later)
                        .collect();
                    played.extend(spoken.iter().filter(|speech| speech.start < shared).map(
                        |speech| Speech {
                            start: speech.start + later,
                            end: speech.end + later,
                        },
                    ));
                    played
                }
            };
        // What an added scene says, half the time.
        for &(cut, by) in &self.release.cuts {
            if by > 0.0 && random.chance(0.5) {
                let resumes = self.release.at(cut).expect("an added scene hides nothing");
                let mut at = resumes - by + 1.0;
                let until = at + by - 5.0;
                while at < until {
                    let end = at + random.between(0.7, 3.0);
                    played.push(Speech { start: at, end });
                    at = end + random.between(0.2, 4.0);
                }
            }
        }
        played.retain(|speech| speech.start >= 0.0);
        played.sort_by(|a, b| a.start.total_cmp(&b.start));

        let reference = if let Some(gaps) = &self.speech {
            Reference::Speech(activity(random, &played, gaps))
        } else {
            let read: Vec<_> = subtitle(random, &played, self.reference)
                .into_iter()
                .step_by(self.reference_keeps)
                .filter(|line| line.start < self.read_to * 60.0)
                .collect();
            let track = Document::parse(srt(&read)).expect("a valid subtitle");
            Reference::Cues(track.track().clone())
        };

        let same = matches!(self.other, Other::Same);
        Trial {
            reference,
            truth: Truth {
                starts: lines
                    .iter()
                    .map(|line| self.release.at(line.start).filter(|_| same))
                    .collect(),
                stretches: lines
                    .iter()
                    .map(|line| self.release.stretch(line.start))
                    .collect(),
                wrong_film: !same,
            },
            subtitle: Document::parse(srt(&lines)).expect("a valid subtitle"),
            release: self.release,
        }
    }
}
