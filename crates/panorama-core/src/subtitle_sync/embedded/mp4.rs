//! MP4 and its relatives. A subtitle track there is a row of samples whose lengths the header
//! lists, with an empty sample wherever nothing shows.
use super::{EmbeddedTrack, Film, Span, Stop, Unreadable, big_endian, cue_track, micros};
use crate::subtitle_sync::MAX_CUES;
use std::ops::Range;

/// Boxes in one place. A film has a handful, and a header one for each track.
const BOXES: usize = 512;
/// Lines and the gaps between them.
const SAMPLES: usize = 2 * MAX_CUES + 1;

struct Atom {
    kind: [u8; 4],
    body: Range<u64>,
}

pub(super) fn tracks(film: &Film) -> Result<Vec<EmbeddedTrack>, Stop> {
    let header = find(film, 0..film.size, b"moov")?.ok_or(Unreadable::NoIndex)?;
    let atoms = atoms(film, header.clone())?;
    let ticks = match atoms.iter().find(|atom| &atom.kind == b"mvhd") {
        Some(atom) => clock(film, atom)?.0,
        None => return Err(Unreadable::Malformed.into()),
    };
    let mut tracks = Vec::new();
    for atom in atoms.iter().filter(|atom| &atom.kind == b"trak") {
        tracks.extend(track(film, atom.body.clone(), ticks)?);
    }
    Ok(tracks)
}

/// The boxes in `range`, in order.
fn atoms(film: &Film, range: Range<u64>) -> Result<Vec<Atom>, Stop> {
    let mut atoms = Vec::new();
    let mut at = range.start;
    while at < range.end {
        if atoms.len() == BOXES {
            return Err(Unreadable::TooLarge.into());
        }
        let atom = atom(film, at, range.end)?;
        at = atom.body.end;
        atoms.push(atom);
    }
    Ok(atoms)
}

/// The first `kind` in `range`, without looking past it.
fn find(film: &Film, range: Range<u64>, kind: &[u8; 4]) -> Result<Option<Range<u64>>, Stop> {
    let mut at = range.start;
    for _ in 0..BOXES {
        if at >= range.end {
            return Ok(None);
        }
        let atom = atom(film, at, range.end)?;
        if &atom.kind == kind {
            return Ok(Some(atom.body));
        }
        at = atom.body.end;
    }
    Err(Unreadable::TooLarge.into())
}

fn atom(film: &Film, at: u64, end: u64) -> Result<Atom, Stop> {
    let malformed = || Stop::from(Unreadable::Malformed);
    let short = film.read(at..at.checked_add(8).ok_or_else(malformed)?)?;
    let (header, size) = match big_endian(&short[..4]) {
        0 => (8, end - at),
        1 => (16, big_endian(&film.read(at + 8..at + 16)?)),
        size => (8, size),
    };
    let ends = at.checked_add(size).filter(|ends| *ends <= end);
    let ends = ends.filter(|_| size >= header).ok_or_else(malformed)?;
    Ok(Atom {
        kind: short[4..8].try_into().expect("four bytes"),
        body: at + header..ends,
    })
}

/// A box small enough to read whole.
struct Table(Vec<u8>);

impl Table {
    fn number(&self, at: usize, len: usize) -> Result<u64, Unreadable> {
        let bytes = at.checked_add(len).and_then(|end| self.0.get(at..end));
        bytes.map(big_endian).ok_or(Unreadable::Malformed)
    }

    /// Version 1 has 64-bit times.
    fn wide(&self) -> Result<bool, Unreadable> {
        Ok(self.number(0, 1)? == 1)
    }

    /// `N`-byte rows after a count at `at`.
    fn rows<const N: usize>(&self, at: usize) -> Result<Vec<[u8; N]>, Unreadable> {
        let count = usize::try_from(self.number(at, 4)?).map_err(|_| Unreadable::TooLarge)?;
        if count > SAMPLES {
            return Err(Unreadable::TooLarge);
        }
        let rows = self.0.get(at + 4..at + 4 + count * N);
        let rows = rows.ok_or(Unreadable::Malformed)?;
        Ok(rows.as_chunks::<N>().0.to_vec())
    }
}

/// Ticks a second, and where what follows the times starts.
fn clock(film: &Film, atom: &Atom) -> Result<(u64, Table), Stop> {
    let table = Table(film.read(atom.body.clone())?);
    let at = if table.wide()? { 20 } else { 12 };
    match table.number(at, 4)? {
        0 => Err(Unreadable::Malformed.into()),
        ticks => Ok((ticks, table)),
    }
}

/// One track's subtitle, or `None` when it isn't one that can be timed.
fn track(film: &Film, body: Range<u64>, movie: u64) -> Result<Option<EmbeddedTrack>, Stop> {
    let inside = atoms(film, body)?;
    let get = |atoms: &[Atom], kind: &[u8; 4]| {
        let atom = atoms.iter().find(|atom| &atom.kind == kind);
        atom.map(|atom| atom.body.clone())
    };
    let Some(media) = get(&inside, b"mdia") else {
        return Ok(None);
    };
    let media = atoms(film, media)?;
    let Some(handler) = get(&media, b"hdlr") else {
        return Ok(None);
    };
    let handler = Table(film.read(handler)?);
    if !matches!(handler.0.get(8..12), Some(b"sbtl" | b"text" | b"subt")) {
        return Ok(None);
    }
    let malformed = || Stop::from(Unreadable::Malformed);
    let header = media.iter().find(|atom| &atom.kind == b"mdhd");
    let (ticks, header) = clock(film, header.ok_or_else(malformed)?)?;
    let language = header.number(if header.wide()? { 32 } else { 20 }, 2)?;
    let info = get(&media, b"minf").ok_or_else(malformed)?;
    let samples = find(film, info, b"stbl")?.ok_or_else(malformed)?;
    let samples = atoms(film, samples)?;
    let read = |kind| match get(&samples, kind) {
        Some(body) => film.read(body).map(Table),
        None => Err(malformed()),
    };

    // The largest sample that still shows nothing.
    let empty = match read(b"stsd")?.0.get(12..16) {
        Some(b"tx3g" | b"text") => 2,
        Some(b"wvtt") => 8,
        _ => return Ok(None),
    };
    let sizes = read(b"stsz")?;
    let sizes = match sizes.number(4, 4)? {
        0 => sizes.rows::<4>(8)?,
        _ => return Ok(None),
    };
    let Some(delay) = delay(film, get(&inside, b"edts"), movie, ticks)? else {
        return Ok(None);
    };
    let mut spans = Vec::new();
    let mut at = 0i128;
    let mut sizes = sizes.iter();
    for row in read(b"stts")?.rows::<8>(4)? {
        let (count, lasts) = (big_endian(&row[..4]), big_endian(&row[4..]));
        for _ in 0..count {
            let Some(size) = sizes.next() else {
                return Err(malformed());
            };
            let next = at + i128::from(lasts);
            if big_endian(size) > empty {
                let time = |at: i128| micros((at + delay).max(0), ticks).ok_or_else(malformed);
                spans.push(Span {
                    start: time(at)?,
                    end: time(next)?,
                });
            }
            at = next;
        }
    }
    let number = film.read(get(&inside, b"tkhd").ok_or_else(malformed)?)?;
    let number = Table(number);
    let number = number.number(if number.wide()? { 20 } else { 12 }, 4)?;
    Ok(cue_track(spans).map(|cues| EmbeddedTrack {
        number,
        language: three_letters(language),
        forced: false,
        hearing_impaired: false,
        commentary: false,
        partial: false,
        cues,
    }))
}

/// How much later than its own clock says the track plays, in its ticks. `None` for one that is
/// cut up, whose lines would need moving apart.
fn delay(
    film: &Film,
    edits: Option<Range<u64>>,
    movie: u64,
    ticks: u64,
) -> Result<Option<i128>, Stop> {
    let list = match edits {
        Some(edits) => find(film, edits, b"elst")?,
        None => None,
    };
    let Some(list) = list else {
        return Ok(Some(0));
    };
    let list = Table(film.read(list)?);
    let wide = list.wide()?;
    let rows: Vec<(u64, i64, u64)> = if wide {
        let row = |row: &[u8; 20]| {
            let (lasts, from) = (big_endian(&row[..8]), big_endian(&row[8..16]));
            (lasts, from as i64, big_endian(&row[16..18]))
        };
        list.rows::<20>(4)?.iter().map(row).collect()
    } else {
        let row = |row: &[u8; 12]| {
            let (lasts, from) = (big_endian(&row[..4]), big_endian(&row[4..8]));
            (
                lasts,
                i64::from(from as u32 as i32),
                big_endian(&row[8..10]),
            )
        };
        list.rows::<12>(4)?.iter().map(row).collect()
    };
    let mut waits = 0i128;
    let mut plays = None;
    for (lasts, from, speed) in rows {
        match (from, plays) {
            (-1, None) => waits += i128::from(lasts) * i128::from(ticks) / i128::from(movie),
            (0.., None) if speed == 1 => plays = Some(i128::from(from)),
            _ => return Ok(None),
        }
    }
    Ok(Some(waits - plays.unwrap_or(0)))
}

/// Three letters packed in fifteen bits.
fn three_letters(packed: u64) -> Option<String> {
    let letters = [10, 5, 0].map(|shift| (packed >> shift & 0x1F) as u8 + 0x60);
    let language = letters
        .iter()
        .all(u8::is_ascii_lowercase)
        .then(|| letters.iter().map(|letter| char::from(*letter)).collect());
    language.filter(|language: &String| language != "und")
}
