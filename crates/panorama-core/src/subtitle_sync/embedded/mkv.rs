//! Matroska and WebM. Their index lists every subtitle line with its time, and usually how long
//! it shows, because each one can be jumped to.
use super::{
    EmbeddedTrack, Film, Micros, Span, Stop, Unreadable, big_endian, cue_track, micros,
    names_a_commentary, names_a_part, names_sounds,
};
use std::{collections::BTreeMap, ops::Range};

pub(super) const MAGIC: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];

const SEGMENT: u32 = 0x1853_8067;
const SEEK_HEAD: u32 = 0x114D_9B74;
const SEEK: u32 = 0x4DBB;
const SEEK_ID: u32 = 0x53AB;
const SEEK_POSITION: u32 = 0x53AC;
const INFO: u32 = 0x1549_A966;
const TIMESTAMP_SCALE: u32 = 0x2A_D7B1;
const CLUSTER: u32 = 0x1F43_B675;
const TIMESTAMP: u32 = 0xE7;
const SIMPLE_BLOCK: u32 = 0xA3;
const BLOCK_GROUP: u32 = 0xA0;

const TRACKS: u32 = 0x1654_AE6B;
const TRACK_ENTRY: u32 = 0xAE;
const TRACK_NUMBER: u32 = 0xD7;
const TRACK_TYPE: u32 = 0x83;
const CODEC: u32 = 0x86;
const NAME: u32 = 0x536E;
const LANGUAGE: u32 = 0x22_B59C;
const LANGUAGE_BCP47: u32 = 0x22_B59D;
const FORCED: u32 = 0x55AA;
const HEARING_IMPAIRED: u32 = 0x55AB;
const COMMENTARY: u32 = 0x55AF;

const CUES: u32 = 0x1C53_BB6B;
const CUE_POINT: u32 = 0xBB;
const CUE_TIME: u32 = 0xB3;
const CUE_POSITIONS: u32 = 0xB7;
const CUE_TRACK: u32 = 0xF7;
const CUE_DURATION: u32 = 0xB2;

const SUBTITLE: u64 = 17;
/// Elements before the first picture. A file has about eight.
const TOP_LEVEL: usize = 64;
const SEEK_HEADS: usize = 4;
/// Entries looked at in one table of contents, which has one for each part of the file.
const SEEKS: usize = 64;
const SEEK_HEAD_BYTES: u64 = 64 * 1024;
/// Elements in a cluster before its first picture: its time, and up to a few others.
const CLUSTER_HEAD: usize = 8;
const NANOS: u64 = 1_000_000_000;

/// An element in the file: what it is, and where its content lies. The content's length is
/// unknown for one written live.
struct Element {
    id: u32,
    start: u64,
    end: Option<u64>,
}

/// The parts of the file that matter here.
#[derive(Default)]
struct Parts {
    info: Option<Range<u64>>,
    tracks: Option<Range<u64>>,
    cues: Option<Range<u64>>,
    /// Where the content of the first cluster starts.
    cluster: Option<u64>,
}

impl Parts {
    fn slot(&mut self, id: u32) -> Option<&mut Option<Range<u64>>> {
        match id {
            INFO => Some(&mut self.info),
            TRACKS => Some(&mut self.tracks),
            CUES => Some(&mut self.cues),
            _ => None,
        }
    }
}

pub(super) fn tracks(film: &Film) -> Result<Vec<EmbeddedTrack>, Stop> {
    let parts = parts(film)?;
    let entries = film.read(parts.tracks.ok_or(Unreadable::NoIndex)?)?;
    let mut subtitles = BTreeMap::new();
    for entry in Children(&entries).of(TRACK_ENTRY) {
        if let Some(entry) = Entry::of(entry?)? {
            subtitles.insert(entry.number, (entry, Vec::new()));
        }
    }
    if subtitles.is_empty() {
        return Ok(Vec::new());
    }
    let scale = match parts.info {
        Some(info) => Children(&film.read(info)?).number(TIMESTAMP_SCALE)?,
        None => None,
    };
    let scale = scale.unwrap_or(1_000_000);
    let time = |ticks: u64| {
        i128::from(ticks)
            .checked_mul(i128::from(scale))
            .and_then(|nanos| micros(nanos, NANOS))
            .ok_or(Unreadable::Malformed)
    };

    let cues = film.read(parts.cues.ok_or(Unreadable::NoIndex)?)?;
    // Players count from the time of the first cluster, which may come before any picture.
    let opens = match parts.cluster {
        Some(cluster) => cluster_time(film, cluster)?.map(time).transpose()?,
        None => None,
    };
    // Without one, from the first picture the index lists.
    let mut film_starts: Option<Micros> = None;
    for point in Children(&cues).of(CUE_POINT) {
        let point = Children(point?);
        let at = time(point.number(CUE_TIME)?.ok_or(Unreadable::Malformed)?)?;
        for position in point.of(CUE_POSITIONS) {
            let position = Children(position?);
            let track = position.number(CUE_TRACK)?.ok_or(Unreadable::Malformed)?;
            let Some((_, spans)) = subtitles.get_mut(&track) else {
                film_starts = Some(film_starts.map_or(at, |first| first.min(at)));
                continue;
            };
            let shows = time(position.number(CUE_DURATION)?.unwrap_or(0))?;
            let end = at.checked_add(shows).ok_or(Unreadable::Malformed)?;
            spans.push(Span { start: at, end });
        }
    }

    let start = opens.or(film_starts).unwrap_or_default();
    let from_start = |at: Micros| Micros(at.0.saturating_sub(start.0).max(0));
    let tracks = subtitles.into_values().filter_map(|(entry, spans)| {
        let spans = spans.into_iter().map(|span| Span {
            start: from_start(span.start),
            end: from_start(span.end),
        });
        entry.track(spans.collect())
    });
    let tracks: Vec<_> = tracks.collect();
    if tracks.is_empty() {
        // The index leaves the subtitles out.
        return Err(Unreadable::NoIndex.into());
    }
    Ok(tracks)
}

/// Finds the parts in front of the film, and through its table of contents those behind it.
fn parts(film: &Film) -> Result<Parts, Stop> {
    let header = element(film, 0)?;
    let segment = element(film, header.end.ok_or(Unreadable::Malformed)?)?;
    if segment.id != SEGMENT {
        return Err(Unreadable::Malformed.into());
    }
    let end = segment.end.unwrap_or(film.size).min(film.size);
    let mut parts = Parts::default();
    let mut contents = Vec::new();
    let mut at = segment.start;
    for _ in 0..TOP_LEVEL {
        if at >= end {
            break;
        }
        let found = element(film, at)?;
        if found.id == CLUSTER {
            parts.cluster = Some(found.start);
            break;
        }
        let Some(ends) = found.end else {
            break;
        };
        if found.id == SEEK_HEAD {
            contents.push(found.start..ends);
        } else if let Some(slot) = parts.slot(found.id) {
            slot.get_or_insert(found.start..ends);
        }
        at = ends;
    }
    let mut read = 0;
    while read < contents.len().min(SEEK_HEADS) {
        let range = contents[read].clone();
        read += 1;
        if range.end - range.start > SEEK_HEAD_BYTES {
            continue;
        }
        let table = film.read(range)?;
        for seek in Children(&table).of(SEEK).take(SEEKS) {
            let seek = Children(seek?);
            let (Some(id), Some(position)) = (seek.number(SEEK_ID)?, seek.number(SEEK_POSITION)?)
            else {
                continue;
            };
            let id = u32::try_from(id).map_err(|_| Unreadable::Malformed)?;
            let wanted = id == SEEK_HEAD || parts.slot(id).is_some_and(|slot| slot.is_none());
            let Some(at) = segment.start.checked_add(position).filter(|at| *at < end) else {
                continue;
            };
            if !wanted || contents.iter().any(|known| known.contains(&at)) {
                continue;
            }
            let found = element(film, at)?;
            let Some(range) = found.end.map(|end| found.start..end) else {
                continue;
            };
            // A file edited in place may leave its table pointing at something else.
            if found.id != id {
                continue;
            }
            if id == SEEK_HEAD {
                if !contents.contains(&range) {
                    contents.push(range);
                }
            } else if let Some(slot) = parts.slot(id) {
                *slot = Some(range);
            }
        }
    }
    Ok(parts)
}

/// The time of the cluster whose content starts at `at`, or `None` if it doesn't say in front of
/// its first picture.
fn cluster_time(film: &Film, mut at: u64) -> Result<Option<u64>, Stop> {
    for _ in 0..CLUSTER_HEAD {
        let found = match element(film, at) {
            Ok(found) => found,
            Err(Stop::Refuse(_)) => return Ok(None),
            Err(need) => return Err(need),
        };
        let Some(end) = found.end else {
            return Ok(None);
        };
        match found.id {
            TIMESTAMP if end - found.start <= 8 => {
                return film
                    .read(found.start..end)
                    .map(|time| Some(big_endian(&time)));
            }
            TIMESTAMP | SIMPLE_BLOCK | BLOCK_GROUP | CLUSTER | CUES => return Ok(None),
            _ => at = end,
        }
    }
    Ok(None)
}

/// The element at `at`.
fn element(film: &Film, at: u64) -> Result<Element, Stop> {
    let header = film.read(at..at.saturating_add(12).min(film.size))?;
    let (id, size, length) = header_of(&header).ok_or(Unreadable::Malformed)?;
    let start = at + length as u64;
    let end = match size {
        None => None,
        Some(size) => Some(
            start
                .checked_add(size)
                .filter(|end| *end <= film.size)
                .ok_or(Unreadable::Malformed)?,
        ),
    };
    Ok(Element { id, start, end })
}

/// An element's id, the size of its content if known, and how long this header is.
fn header_of(bytes: &[u8]) -> Option<(u32, Option<u64>, usize)> {
    let id_len = bytes.first()?.leading_zeros() as usize + 1;
    if id_len > 4 {
        return None;
    }
    let id = big_endian(bytes.get(..id_len)?) as u32;
    let size_len = bytes.get(id_len)?.leading_zeros() as usize + 1;
    if size_len > 8 {
        return None;
    }
    let most = (1u64 << (7 * size_len)) - 1;
    let size = big_endian(bytes.get(id_len..id_len + size_len)?) & most;
    Some((id, (size != most).then_some(size), id_len + size_len))
}

/// The elements inside one that has been read whole.
#[derive(Clone, Copy)]
struct Children<'a>(&'a [u8]);

impl<'a> Iterator for Children<'a> {
    type Item = Result<(u32, &'a [u8]), Unreadable>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let split = || {
            let (id, size, length) = header_of(self.0)?;
            let end = usize::try_from(size?).ok()?.checked_add(length)?;
            Some((id, self.0.get(length..end)?, &self.0[end..]))
        };
        match split() {
            Some((id, content, rest)) => {
                self.0 = rest;
                Some(Ok((id, content)))
            }
            None => {
                self.0 = &[];
                Some(Err(Unreadable::Malformed))
            }
        }
    }
}

impl<'a> Children<'a> {
    fn of(self, wanted: u32) -> impl Iterator<Item = Result<&'a [u8], Unreadable>> {
        self.filter_map(move |child| match child {
            Ok((id, content)) => (id == wanted).then_some(Ok(content)),
            Err(why) => Some(Err(why)),
        })
    }

    fn first(self, wanted: u32) -> Result<Option<&'a [u8]>, Unreadable> {
        self.of(wanted).next().transpose()
    }

    fn number(self, wanted: u32) -> Result<Option<u64>, Unreadable> {
        match self.first(wanted)? {
            Some(bytes) if bytes.len() > 8 => Err(Unreadable::Malformed),
            Some(bytes) => Ok(Some(big_endian(bytes))),
            None => Ok(None),
        }
    }

    fn text(self, wanted: u32) -> Result<Option<String>, Unreadable> {
        let bytes = self.first(wanted)?;
        Ok(bytes.map(|bytes| {
            String::from_utf8_lossy(bytes)
                .trim_end_matches('\0')
                .to_owned()
        }))
    }
}

/// A text subtitle, as the file describes it.
struct Entry {
    number: u64,
    language: String,
    name: String,
    forced: bool,
    hearing_impaired: bool,
    commentary: bool,
}

impl Entry {
    /// `None` for pictures, sound, and subtitles drawn as pictures, whose lines are written once
    /// to appear and again to go away.
    fn of(entry: &[u8]) -> Result<Option<Self>, Unreadable> {
        let entry = Children(entry);
        let codec = entry.text(CODEC)?.unwrap_or_default();
        if entry.number(TRACK_TYPE)? != Some(SUBTITLE) || !codec.starts_with("S_TEXT/") {
            return Ok(None);
        }
        let flag = |id| Ok::<_, Unreadable>(entry.number(id)? == Some(1));
        let language = match entry.text(LANGUAGE_BCP47)? {
            Some(language) => language,
            // What a file that says nothing means.
            None => entry.text(LANGUAGE)?.unwrap_or_else(|| "eng".into()),
        };
        Ok(Some(Self {
            number: entry.number(TRACK_NUMBER)?.ok_or(Unreadable::Malformed)?,
            language,
            name: entry.text(NAME)?.unwrap_or_default(),
            forced: flag(FORCED)?,
            hearing_impaired: flag(HEARING_IMPAIRED)?,
            commentary: flag(COMMENTARY)?,
        }))
    }

    fn track(self, spans: Vec<Span>) -> Option<EmbeddedTrack> {
        Some(EmbeddedTrack {
            number: self.number,
            language: Some(self.language).filter(|language| language != "und"),
            forced: self.forced,
            hearing_impaired: self.hearing_impaired || names_sounds(&self.name),
            commentary: self.commentary || names_a_commentary(&self.name),
            partial: names_a_part(&self.name),
            cues: cue_track(spans)?,
        })
    }
}
