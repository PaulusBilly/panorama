//! When the lines of a film's own subtitles show, read from the file's index and never from the
//! film itself. Nothing here fetches anything: it says which bytes it still needs, so the caller
//! decides where they may come from, and may refuse.
mod mkv;
mod mp4;
#[cfg(test)]
pub(crate) mod tests;

use super::{Cue, CueKind, CueTrack, Micros, Span, align};
use bytes::Bytes;
use std::{collections::BTreeMap, future::Future, ops::Range};

/// Bytes are asked for in whole blocks, so a walk over small headers takes few rounds.
const BLOCK: u64 = 64 * 1024;
/// Most bytes looked at in one film. The index of a long one with thirty subtitles is about 3 MB.
const MOST: u64 = 24 * 1024 * 1024;
/// Most rounds of asking. A well-formed file takes under ten.
const ROUNDS: usize = 200;

/// Why a film's own subtitles can't be used to time another by.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unreadable {
    /// Neither Matroska nor MP4.
    Format,
    /// The file says nothing about when its subtitles show without reading the film.
    NoIndex,
    /// Its structure contradicts itself or runs past the end.
    Malformed,
    /// More than this is willing to read.
    TooLarge,
    /// The caller had no bytes for a part it needs.
    NotHeld,
}

/// One text subtitle inside the film.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EmbeddedTrack {
    /// The container's own number for it.
    pub number: u64,
    /// As written in the file, such as `eng` or `pt-BR`.
    pub language: Option<String>,
    pub forced: bool,
    pub hearing_impaired: bool,
    pub commentary: bool,
    /// Its name says it only covers signs or songs.
    pub partial: bool,
    /// When its lines show. A line ends where it starts if the file doesn't say.
    pub cues: CueTrack,
}

impl EmbeddedTrack {
    /// Whether it should have a line for everything that is said.
    pub fn covers_dialogue(&self) -> bool {
        !(self.forced || self.commentary || self.partial)
    }
}

/// Most of the film's own subtitles worth comparing another with.
const REFERENCES: usize = 3;
/// How much of the fullest track's lines another must have. Less is signs, or one language of
/// several, even when nothing in the file says so.
const FULL_ENOUGH: f64 = 1.0 / 3.0;

/// The film's own subtitles to time another by, the best first: full ones, those in the same
/// language before others, and rather without the sounds written out, which nobody says. `true`
/// when the language is the same. Between languages lines split differently, so a match there
/// only counts as a hint.
pub fn references(
    tracks: &[EmbeddedTrack],
    same_language: impl Fn(&str) -> bool,
) -> Vec<(&EmbeddedTrack, bool)> {
    let full: Vec<_> = tracks
        .iter()
        .filter(|track| track.covers_dialogue() && !align::sparse(&track.cues.line_starts()))
        .collect();
    let lines = |track: &EmbeddedTrack| track.cues.cues().len();
    let most = full.iter().map(|track| lines(track)).max().unwrap_or(0);
    let mut ranked: Vec<_> = full
        .into_iter()
        .filter(|track| lines(track) as f64 >= most as f64 * FULL_ENOUGH)
        .map(|track| (track, track.language.as_deref().is_some_and(&same_language)))
        .collect();
    ranked.sort_by_key(|(track, same)| {
        std::cmp::Reverse((*same, !track.hearing_impaired, lines(track)))
    });
    ranked.truncate(REFERENCES);
    ranked
}

#[derive(Debug)]
pub enum Step {
    /// Hand these bytes to [`IndexReader::give`], then ask again.
    Need(Range<u64>),
    Done(Vec<EmbeddedTrack>),
}

/// Reads the index of one film as its bytes arrive.
pub struct IndexReader {
    film: Film,
}

impl IndexReader {
    pub fn new(size: u64) -> Self {
        Self {
            film: Film {
                size,
                blocks: BTreeMap::new(),
            },
        }
    }

    pub fn step(&self) -> Result<Step, Unreadable> {
        match self.tracks() {
            Ok(tracks) => Ok(Step::Done(tracks)),
            Err(Stop::Need(range)) => {
                let held = self.film.blocks.len() as u64 * BLOCK;
                if held + (range.end - range.start) > MOST {
                    return Err(Unreadable::TooLarge);
                }
                Ok(Step::Need(range))
            }
            Err(Stop::Refuse(why)) => Err(why),
        }
    }

    fn tracks(&self) -> Result<Vec<EmbeddedTrack>, Stop> {
        if self.film.size < 16 {
            return Err(Unreadable::Format.into());
        }
        let magic = self.film.read(0..12)?;
        if magic.starts_with(&mkv::MAGIC) {
            mkv::tracks(&self.film)
        } else if &magic[4..8] == b"ftyp" {
            mp4::tracks(&self.film)
        } else {
            Err(Unreadable::Format.into())
        }
    }

    /// The bytes asked for last, from their start.
    pub fn give(&mut self, start: u64, bytes: &Bytes) {
        let whole = |at: usize| (start + at as u64 + BLOCK).min(self.film.size) - start;
        for at in (0..bytes.len()).step_by(BLOCK as usize) {
            let end = whole(at) as usize;
            if start.is_multiple_of(BLOCK) && end <= bytes.len() {
                let block = Bytes::copy_from_slice(&bytes[at..end]);
                self.film.blocks.insert(start + at as u64, block);
            }
        }
    }
}

/// Reads the index of a film of `size` bytes through `bytes`, which answers `None` for what it
/// would have to download. A large index takes long enough to parse to hold up downloads, so that
/// is done on Tokio's blocking threads. None of them ever waits for `bytes`, which may need one of
/// them itself.
pub async fn read_index<F, B>(size: u64, bytes: F) -> Result<Vec<EmbeddedTrack>, Unreadable>
where
    F: Fn(Range<u64>) -> B,
    B: Future<Output = Option<Bytes>>,
{
    let mut reader = IndexReader::new(size);
    let mut arrived = None;
    for _ in 0..ROUNDS {
        let parsed = tokio::task::spawn_blocking(move || {
            if let Some((start, bytes)) = arrived {
                reader.give(start, &bytes);
            }
            let step = reader.step();
            (reader, step)
        });
        let step;
        (reader, step) = parsed.await.map_err(|_| Unreadable::Malformed)?;
        match step? {
            Step::Done(tracks) => return Ok(tracks),
            Step::Need(range) => {
                let start = range.start;
                arrived = Some((start, whole(&range, bytes(range.clone()).await)?));
            }
        }
    }
    Err(Unreadable::TooLarge)
}

/// The same on the calling thread, for bytes that are read there too.
pub fn read_index_here(
    size: u64,
    mut bytes: impl FnMut(Range<u64>) -> Option<Bytes>,
) -> Result<Vec<EmbeddedTrack>, Unreadable> {
    let mut reader = IndexReader::new(size);
    for _ in 0..ROUNDS {
        match reader.step()? {
            Step::Done(tracks) => return Ok(tracks),
            Step::Need(range) => reader.give(range.start, &whole(&range, bytes(range.clone()))?),
        }
    }
    Err(Unreadable::TooLarge)
}

/// What was read of `range`, if that is all of it.
fn whole(range: &Range<u64>, bytes: Option<Bytes>) -> Result<Bytes, Unreadable> {
    bytes
        .filter(|got| got.len() as u64 == range.end - range.start)
        .ok_or(Unreadable::NotHeld)
}

/// Why reading stopped: for more bytes, or for good.
enum Stop {
    Need(Range<u64>),
    Refuse(Unreadable),
}

impl From<Unreadable> for Stop {
    fn from(why: Unreadable) -> Self {
        Self::Refuse(why)
    }
}

/// The parts of the film read so far.
struct Film {
    size: u64,
    blocks: BTreeMap<u64, Bytes>,
}

impl Film {
    /// The bytes of `range`, or which blocks are still missing.
    fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Stop> {
        if range.start > range.end || range.end > self.size {
            return Err(Unreadable::Malformed.into());
        }
        if range.end - range.start > MOST {
            return Err(Unreadable::TooLarge.into());
        }
        let first = range.start / BLOCK * BLOCK;
        let blocks = (first..range.end).step_by(BLOCK as usize);
        if let Some(missing) = blocks.clone().find(|at| !self.blocks.contains_key(at)) {
            let end = range.end.next_multiple_of(BLOCK).min(self.size);
            return Err(Stop::Need(missing..end));
        }
        let mut bytes = Vec::with_capacity((range.end - range.start) as usize);
        for at in blocks {
            let block = &self.blocks[&at];
            let from = range.start.saturating_sub(at) as usize;
            let to = block.len().min((range.end - at) as usize);
            bytes.extend_from_slice(&block[from.min(to)..to]);
        }
        Ok(bytes)
    }
}

fn big_endian(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |number, byte| number << 8 | u64::from(*byte))
}

/// One cue per moment something appears: styled subtitles write several at once for one line.
fn cue_track(mut spans: Vec<Span>) -> Option<CueTrack> {
    spans.sort_by_key(|span| (span.start, std::cmp::Reverse(span.end)));
    spans.dedup_by_key(|span| span.start);
    let cue = |span| Cue {
        span,
        kind: CueKind::Dialogue,
    };
    CueTrack::new(spans.into_iter().map(cue).collect()).ok()
}

fn words(name: &str) -> Vec<String> {
    name.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn has_any(words: &[String], wanted: &[&str]) -> bool {
    words.iter().any(|word| wanted.contains(&word.as_str()))
}

/// Whether a track's name says it leaves most of the dialogue out.
fn names_a_part(name: &str) -> bool {
    const FORCED: &[&str] = &[
        "forced",
        "forzado",
        "forzados",
        "forzada",
        "forzadas",
        "forcé",
        "forcés",
        "forcée",
        "forcées",
        "forzati",
        "erzwungen",
        "erzwungene",
    ];
    const SONGS: &[&str] = &["sign", "signs", "song", "songs", "karaoke", "lyrics"];
    const WHOLE: &[&str] = &[
        "dialogue",
        "dialogues",
        "dialog",
        "dialogs",
        "full",
        "complete",
    ];
    let words = words(name);
    let forced = words.iter().enumerate().any(|(at, word)| {
        FORCED.contains(&word.as_str())
            && !(at > 0 && matches!(words[at - 1].as_str(), "non" | "not"))
    });
    let foreign = has_any(&words, &["foreign"]) && has_any(&words, &["part", "parts", "only"]);
    forced || foreign || (has_any(&words, SONGS) && !has_any(&words, WHOLE))
}

fn names_a_commentary(name: &str) -> bool {
    words(name).iter().any(|word| {
        ["comment", "comentari", "kommentar"]
            .iter()
            .any(|start| word.starts_with(start))
    })
}

/// Whether a track's name says it writes out sounds for those who can't hear them.
fn names_sounds(name: &str) -> bool {
    let words = words(name);
    has_any(&words, &["sdh", "cc", "hoh", "deaf"])
        || words
            .windows(2)
            .any(|two| two[0] == "hearing" && matches!(two[1].as_str(), "impaired" | "impairment"))
        || words
            .windows(3)
            .any(|three| three[0] == "hard" && three[1] == "of" && three[2] == "hearing")
}

/// `units` of a clock that ticks `per_second` times a second.
fn micros(units: i128, per_second: u64) -> Option<Micros> {
    let micros = units.checked_mul(1_000_000)? / i128::from(per_second.max(1));
    i64::try_from(micros).ok().map(Micros)
}
