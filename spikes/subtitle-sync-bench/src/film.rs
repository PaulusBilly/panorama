//! Films as when people speak, the subtitles written for them, and what other releases do to both.
use crate::{
    random::Random,
    subtitle_sync::{Micros, SpeechActivity},
};

/// Someone speaking, in seconds.
#[derive(Clone, Copy, Debug)]
pub struct Speech {
    pub start: f64,
    pub end: f64,
}

/// Scenes of talk with quiet between them. Some films talk through, some hardly: 5 to 16 lines a
/// minute.
pub fn film(random: &mut Random, minutes: f64) -> Vec<Speech> {
    let length = minutes * 60.0;
    let quiet = random.between(0.3, 3.0);
    let mut spoken = Vec::new();
    let mut at = random.between(20.0, 50.0);
    while at < length - 60.0 {
        let scene = at + random.between(30.0, 240.0);
        while at < scene.min(length - 30.0) {
            let end = at + random.between(0.7, 4.2);
            spoken.push(Speech { start: at, end });
            at = end
                + if random.chance(0.6) {
                    random.between(0.1, 0.7)
                } else {
                    1.0 + quiet * random.between(0.0, 5.0)
                };
        }
        at += 4.0 + quiet * random.between(0.0, 30.0);
    }
    spoken
}

/// How one release differs from the one a subtitle was written for.
#[derive(Clone, Debug)]
pub struct Release {
    pub rate: f64,
    pub offset: f64,
    /// Where it is cut, as the subtitle counts, in order. More than zero adds that many seconds
    /// of film there, less removes that many of the subtitle's.
    pub cuts: Vec<(f64, f64)>,
}

impl Release {
    pub fn same() -> Self {
        Self {
            rate: 1.0,
            offset: 0.0,
            cuts: Vec::new(),
        }
    }

    /// Where a moment is in this release, or `None` in a scene it lacks.
    pub fn at(&self, time: f64) -> Option<f64> {
        let mut moved = self.offset;
        for &(cut, by) in &self.cuts {
            if time < cut {
                break;
            }
            if by < 0.0 && time < cut - by {
                return None;
            }
            moved += if by < 0.0 { by * self.rate } else { by };
        }
        Some(time * self.rate + moved)
    }

    /// Which stretch between cuts a moment is in.
    pub fn stretch(&self, time: f64) -> usize {
        self.cuts.iter().filter(|(cut, _)| time >= *cut).count()
    }
}

/// How closely a subtitle follows the speech.
#[derive(Clone, Copy, Debug)]
pub struct Style {
    /// Spread of a line's start around the speech, in seconds.
    pub jitter: f64,
    pub merged: f64,
    pub split: f64,
    pub left_out: f64,
    /// Chance of a described sound in a quiet moment.
    pub sounds: f64,
}

pub const ORIGINAL: Style = Style {
    jitter: 0.06,
    merged: 0.05,
    split: 0.03,
    left_out: 0.01,
    sounds: 0.0,
};
pub const TRANSLATED: Style = Style {
    jitter: 0.12,
    merged: 0.12,
    split: 0.06,
    left_out: 0.05,
    sounds: 0.0,
};

#[derive(Clone, Debug)]
pub struct Line {
    pub start: f64,
    pub end: f64,
    pub text: &'static str,
}

pub fn subtitle(random: &mut Random, spoken: &[Speech], style: Style) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut rest = spoken.iter().copied().peekable();
    while let Some(mut speech) = rest.next() {
        if let Some(next) = rest.peek().copied() {
            let quiet = next.start - speech.end;
            if quiet > 2.5 && random.chance(style.sounds) {
                let start = speech.end + random.between(0.3, 1.0);
                lines.push(Line {
                    start,
                    end: start + 1.2,
                    // A third aren't marked in any way that can be told from dialogue.
                    text: if random.chance(0.33) {
                        "Door slams"
                    } else {
                        "[door slams]"
                    },
                });
            }
            if quiet < 1.0 && next.end - speech.start < 7.0 && random.chance(style.merged) {
                speech.end = next.end;
                rest.next();
            }
        }
        if random.chance(style.left_out) {
            continue;
        }
        let start = (speech.start + random.normal(style.jitter)).max(0.0);
        let end = speech.end + random.between(0.1, 0.8);
        if end - start > 2.0 && random.chance(style.split) {
            let middle = start + (end - start) * random.between(0.35, 0.65);
            for (start, end) in [(start, middle), (middle, end)] {
                lines.push(Line {
                    start,
                    end,
                    text: "Half of what was said",
                });
            }
        } else {
            lines.push(Line {
                start,
                end,
                text: "What was said",
            });
        }
    }
    lines.sort_by(|a, b| a.start.total_cmp(&b.start));
    for i in 1..lines.len() {
        let next = lines[i].start;
        let line = &mut lines[i - 1];
        line.end = line.end.min(next).max(line.start);
    }
    lines
}

/// Seconds as SubRip writes them.
fn stamp(secs: f64) -> String {
    let millis = (secs * 1000.0).round().max(0.0) as u64;
    let (hours, minutes) = (millis / 3_600_000, millis / 60_000 % 60);
    format!(
        "{hours:02}:{minutes:02}:{:02},{:03}",
        millis / 1000 % 60,
        millis % 1000
    )
}

pub fn srt(lines: &[Line]) -> Vec<u8> {
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        let (start, end) = (stamp(line.start), stamp(line.end));
        out += &format!("{}\r\n{start} --> {end}\r\n{}\r\n\r\n", i + 1, line.text);
    }
    out.into_bytes()
}

/// What a voice detector might make of it, every 100 ms: unsure at the edges, fooled by some
/// music, deaf to one line in twenty, and not listening through `gaps` of the film.
pub fn activity(random: &mut Random, spoken: &[Speech], gaps: &[(f64, f64)]) -> SpeechActivity {
    const STEP: f64 = 0.1;
    let length = spoken.last().map_or(0.0, |speech| speech.end) + 30.0;
    let mut levels = vec![0.08f64; (length / STEP) as usize];
    let mut fill = |from: f64, to: f64, level: f64| {
        let to = ((to / STEP) as usize).min(levels.len());
        let from = ((from / STEP) as usize).min(to);
        for each in &mut levels[from..to] {
            *each = each.max(level);
        }
    };
    for speech in spoken {
        if !random.chance(0.05) {
            let late = random.between(-0.05, 0.15);
            fill(speech.start + late, speech.end, random.between(0.6, 0.95));
        }
    }
    let mut at = 0.0;
    while at < length {
        at += random.between(60.0, 400.0);
        let music = random.between(5.0, 40.0);
        fill(at, at + music, random.between(0.2, 0.6));
        at += music;
    }
    let heard = levels
        .iter()
        .enumerate()
        .map(|(i, level)| {
            let at = i as f64 * STEP;
            let heard = !gaps.iter().any(|&(from, to)| (from..to).contains(&at));
            heard.then(|| (level + random.normal(0.1)).clamp(0.0, 1.0) as f32)
        })
        .collect();
    SpeechActivity::new(Micros(100_000), heard).expect("a valid track")
}
