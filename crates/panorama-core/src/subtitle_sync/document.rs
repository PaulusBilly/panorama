//! SubRip and simple WebVTT, read only as far as their timestamps.
use std::ops::Range;

use super::{
    Cue, CueKind, CueTrack, MAX_BYTES, MAX_CUES, MAX_LINE, MAX_TIME, Micros, Refusal, Span,
    TimingMap,
};

const BOM: &[u8] = b"\xef\xbb\xbf";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Format {
    Srt,
    Vtt,
}

/// A subtitle file as downloaded, and where its timestamps are.
#[derive(Clone, Debug)]
pub struct Document {
    bytes: Vec<u8>,
    /// Where its text starts, after a byte order mark.
    body: usize,
    /// Each cue's start and end, in the order of the file.
    stamps: Vec<[Range<usize>; 2]>,
    /// The same as times. An end may come before its start, as written.
    spans: Vec<Span>,
    track: CueTrack,
    /// The first cue is one FFmpeg wouldn't know the file by: it has no number, its arrow has no
    /// spaces, or too much comes before it.
    unknowable: bool,
}

impl Document {
    /// Reads what FFmpeg would play. A line of times that can't be read is left as it is and
    /// counts for nothing, unless such lines are as many as the others. UTF-16 becomes UTF-8.
    pub fn parse(bytes: Vec<u8>) -> Result<Self, Refusal> {
        if bytes.len() > MAX_BYTES {
            return Err(Refusal::TooLarge);
        }
        let bytes = from_utf16(&bytes).unwrap_or(bytes);
        if bytes.len() > MAX_BYTES {
            return Err(Refusal::TooLarge);
        }
        let body = if bytes.starts_with(BOM) { BOM.len() } else { 0 };
        let format = format(&bytes[body..])?;

        let mut stamps: Vec<[Range<usize>; 2]> = Vec::new();
        let mut spans: Vec<Span> = Vec::new();
        let mut cues: Vec<Cue> = Vec::new();
        let mut text = CueText::default();
        let mut owned = false;
        let mut unread = 0;
        let mut first_unread = None;
        for (number, range) in lines(&bytes, body).enumerate() {
            let line = &bytes[range.clone()];
            let number = number + 1;
            if line.len() > MAX_LINE {
                return Err(Refusal::LongLine { line: number });
            }
            let times = contains(line, b"-->")
                .then(|| timing(line, format))
                .flatten();
            let refusal = match &times {
                Some((_, span)) if span.start.max(span.end) > MAX_TIME => Some(Refusal::TimeRange),
                None if meant_as_times(line) => Some(Refusal::Malformed { line: number }),
                _ => None,
            };
            if let Some(refusal) = refusal {
                unread += 1;
                first_unread.get_or_insert(refusal);
                // Its text belongs to no cue.
                owned = false;
                continue;
            }
            let Some((ranges, span)) = times else {
                if format == Format::Vtt {
                    if cues.is_empty() && line.starts_with(b"X-TIMESTAMP-MAP") {
                        return Err(Refusal::TimestampMap);
                    }
                    if has_time_tag(line) {
                        return Err(Refusal::TimesInText);
                    }
                }
                if owned && let Some(cue) = cues.last_mut() {
                    text.read(line);
                    cue.kind = text.kind();
                }
                continue;
            };
            if cues.len() == MAX_CUES {
                return Err(Refusal::TooManyCues);
            }
            stamps.push(ranges.map(|r| range.start + r.start..range.start + r.end));
            spans.push(span);
            cues.push(Cue {
                span: Span {
                    start: span.start,
                    end: span.end.max(span.start),
                },
                kind: CueKind::Dialogue,
            });
            text = CueText::default();
            owned = true;
        }
        if let Some(refusal) = first_unread
            && unread >= cues.len()
        {
            return Err(refusal);
        }
        let unknowable = format == Format::Srt
            && stamps
                .first()
                .is_some_and(|first| !opens_by_itself(&bytes[body..], body, first));
        Ok(Self {
            track: CueTrack::new(cues)?,
            body,
            stamps,
            spans,
            bytes,
            unknowable,
        })
    }

    /// The file, as UTF-8 if it was UTF-16.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn track(&self) -> &CueTrack {
        &self.track
    }

    /// A copy timed by `map`. Every other byte stays, and so does a timestamp that doesn't move.
    /// A time before the film starts becomes zero. A copy that moves anything also opens on its
    /// own, without the file's name: the first cue gets the number and the spaces that takes.
    pub fn retime(&self, map: &TimingMap) -> Vec<u8> {
        let placed: Vec<Span> = map
            .place(&self.spans)
            .into_iter()
            .zip(&self.spans)
            .map(|(now, was)| {
                // Players show a line that ends too early until the next one; so does the copy.
                let short = was.start.0.saturating_sub(was.end.0).max(0);
                Span {
                    start: now.start,
                    end: if short > 0 {
                        Micros(now.start.0.saturating_sub(short))
                    } else {
                        now.end
                    },
                }
            })
            .collect();
        let still = |was: &Span, now: &Span| {
            millis(was.start) == millis(now.start) && millis(was.end) == millis(now.end)
        };
        if self
            .spans
            .iter()
            .zip(&placed)
            .all(|(was, now)| still(was, now))
        {
            return self.bytes.clone();
        }

        let mut out = Vec::with_capacity(self.bytes.len() + self.stamps.len());
        let mut copied = 0;
        if self.unknowable
            && let Some([start, _]) = self.stamps.first()
        {
            out.extend_from_slice(&self.bytes[..self.body]);
            out.extend_from_slice(b"1\n");
            copied = start.start;
        }
        for (index, ((ranges, was), now)) in
            self.stamps.iter().zip(&self.spans).zip(placed).enumerate()
        {
            for (range, was, now) in [
                (&ranges[0], was.start, now.start),
                (&ranges[1], was.end, now.end),
            ] {
                let (was, now) = (millis(was), millis(now));
                if was != now {
                    out.extend_from_slice(&self.bytes[copied..range.start]);
                    write_stamp(&mut out, &self.bytes[range.clone()], now);
                    copied = range.end;
                }
                if self.unknowable && index == 0 && range.start == ranges[0].start {
                    out.extend_from_slice(&self.bytes[copied..range.end]);
                    out.extend_from_slice(b" --> ");
                    copied = ranges[1].start;
                }
            }
        }
        out.extend_from_slice(&self.bytes[copied..]);
        out
    }
}

/// UTF-16 with its byte order mark, as UTF-8 with one. `None` for anything else.
fn from_utf16(bytes: &[u8]) -> Option<Vec<u8>> {
    let unit: fn([u8; 2]) -> u16 = match bytes {
        [0xff, 0xfe, ..] => u16::from_le_bytes,
        [0xfe, 0xff, ..] => u16::from_be_bytes,
        _ => return None,
    };
    let units = bytes.as_chunks::<2>().0.iter().map(|pair| unit(*pair));
    let text: String = char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    Some(text.into_bytes())
}

/// Whether FFmpeg knows the file by its first cue, whose times are at `first`: a number on the
/// first line that isn't empty, then the times from the start of the next, ` --> ` between them.
/// `body` starts `offset` bytes into the file.
fn opens_by_itself(body: &[u8], offset: usize, first: &[Range<usize>; 2]) -> bool {
    /// Most of a line it looks at.
    const LINE: usize = 63;
    /// How soon the first cue's times must be over: within the first KiB, though moved ones may
    /// be a little longer.
    const HEAD: usize = 1_000;
    let [start, end] = first;
    let before = &body[..start.start - offset];
    let blank = |byte: &u8| matches!(byte, b'\n' | b'\r');
    let skipped = before.iter().take_while(|byte| blank(byte)).count();
    let before = &before[skipped..];
    let number = before
        .strip_suffix(b"\r\n")
        .or(before.strip_suffix(b"\n"))
        .or(before.strip_suffix(b"\r"));
    let between = &body[start.end - offset..end.start - offset];
    number.is_some_and(|number| {
        number.len() <= LINE
            && !number.iter().any(blank)
            && number
                .trim_ascii_start()
                .first()
                .is_some_and(u8::is_ascii_digit)
    }) && contains(between, b" --> ")
        && end.end - start.start <= LINE
        && end.end <= HEAD
}

fn millis(time: Micros) -> i64 {
    time.0.max(0).saturating_add(500) / 1_000
}

fn format(body: &[u8]) -> Result<Format, Refusal> {
    if body.contains(&0) {
        return Err(Refusal::Encoding);
    }
    let text = body.trim_ascii_start();
    if text
        .get(..13)
        .is_some_and(|head| head.eq_ignore_ascii_case(b"[script info]"))
    {
        return Err(Refusal::Ass);
    }
    let vtt = body
        .strip_prefix(b"WEBVTT")
        .is_some_and(|rest| matches!(rest.first(), None | Some(b'\n' | b'\r' | b' ' | b'\t')));
    Ok(if vtt { Format::Vtt } else { Format::Srt })
}

/// Lines without their ending, which may be `\n`, `\r\n` or a lone `\r`.
fn lines(bytes: &[u8], mut from: usize) -> impl Iterator<Item = Range<usize>> {
    std::iter::from_fn(move || {
        if from >= bytes.len() {
            return None;
        }
        let start = from;
        let end = bytes[start..]
            .iter()
            .position(|byte| matches!(byte, b'\n' | b'\r'))
            .map_or(bytes.len(), |at| start + at);
        from = end + 1;
        if bytes[end..].starts_with(b"\r\n") {
            from += 1;
        }
        Some(start..end)
    })
}

fn contains(line: &[u8], part: &[u8]) -> bool {
    line.windows(part.len()).any(|window| window == part)
}

/// `<00:01.000>`, which a karaoke line has before each word.
fn has_time_tag(line: &[u8]) -> bool {
    line.split(|&byte| byte == b'<').skip(1).any(|tag| {
        tag.split(|&byte| byte == b'>')
            .next()
            .is_some_and(|tag| vtt_time(tag).is_some())
    })
}

/// `start --> end`, with whatever settings follow.
fn timing(line: &[u8], format: Format) -> Option<([Range<usize>; 2], Span)> {
    let stamp = match format {
        Format::Srt => srt_stamp,
        Format::Vtt => vtt_stamp,
    };
    let arrow = line.windows(3).position(|window| window == b"-->")?;
    let (from, start) = stamp(&line[..arrow], 0)?;
    if !line[from.end..arrow].trim_ascii().is_empty() {
        return None;
    }
    let (until, end) = stamp(line, arrow + 3)?;
    Some(([from, until], Span { start, end }))
}

/// Whether a line with an arrow that holds no times was meant to, rather than being what
/// someone says.
fn meant_as_times(line: &[u8]) -> bool {
    let Some(arrow) = line.windows(3).position(|window| window == b"-->") else {
        return false;
    };
    let before = line[..arrow].trim_ascii();
    let digits = before.strip_prefix(b"-").unwrap_or(before);
    digits.first().is_some_and(u8::is_ascii_digit) && before.contains(&b':')
}

/// The first time at or after `at`, and where it is, read as FFmpeg does: spaces may come before
/// any of its numbers, minutes and seconds may pass 59, and decimals count whole milliseconds, so
/// `,5` is five. What some files have straight after a time, such as a full stop, is left out.
fn srt_stamp(line: &[u8], mut at: usize) -> Option<(Range<usize>, Micros)> {
    let mut start = at;
    let mut parts = [0; 4];
    for (index, part) in parts.iter_mut().enumerate() {
        let (before, most): (&[u8], _) = match index {
            0 => (b"", 3),
            3 => (b",.", 4),
            _ => (b":", 3),
        };
        if !before.is_empty() {
            line.get(at).filter(|byte| before.contains(byte))?;
            at += 1;
        }
        let spaces = line[at..].iter().take_while(|b| b.is_ascii_whitespace());
        at += spaces.count();
        if index == 0 {
            start = at;
        }
        let digits = line[at..].iter().take_while(|b| b.is_ascii_digit()).count();
        if !(1..=most).contains(&digits) {
            return None;
        }
        *part = number(&line[at..at + digits]);
        at += digits;
    }
    let [hours, minutes, seconds, millis] = parts;
    Some((start..at, time(hours, minutes, seconds, millis)?))
}

/// The same for WebVTT, whose times are one word.
fn vtt_stamp(line: &[u8], at: usize) -> Option<(Range<usize>, Micros)> {
    let start = at + line[at..].iter().position(|b| !b.is_ascii_whitespace())?;
    let end = line[start..]
        .iter()
        .position(u8::is_ascii_whitespace)
        .map_or(line.len(), |length| start + length);
    Some((start..end, vtt_time(&line[start..end])?))
}

/// `minutes:seconds.milliseconds`, with or without hours in front.
fn vtt_time(text: &[u8]) -> Option<Micros> {
    let digits = |part: &[u8], count: Range<usize>| {
        (count.contains(&part.len()) && part.iter().all(u8::is_ascii_digit)).then(|| number(part))
    };
    let point = text.iter().rposition(|&byte| byte == b'.')?;
    let millis = digits(&text[point + 1..], 3..4)?;
    let mut parts = text[..point].rsplit(|&byte| byte == b':');
    let seconds = digits(parts.next()?, 1..3)?;
    let minutes = digits(parts.next()?, 1..3)?;
    let hours = match parts.next() {
        Some(hours) => digits(hours, 1..4)?,
        None => 0,
    };
    if parts.next().is_some() || seconds > 59 || minutes > 59 {
        return None;
    }
    time(hours, minutes, seconds, millis)
}

/// The value of a few digits.
fn number(digits: &[u8]) -> i64 {
    digits
        .iter()
        .fold(0, |value, digit| value * 10 + i64::from(digit - b'0'))
}

fn time(hours: i64, minutes: i64, seconds: i64, millis: i64) -> Option<Micros> {
    Micros::from_millis(((hours * 60 + minutes) * 60 + seconds) * 1_000 + millis)
}

/// Writes a time the way the one it replaces was written, with three decimals.
fn write_stamp(out: &mut Vec<u8>, was: &[u8], millis: i64) {
    let point = if was.contains(&b',') { ',' } else { '.' };
    let hour_digits = match was.iter().filter(|&&byte| byte == b':').count() {
        2 => was.iter().take_while(|&&byte| byte != b':').count(),
        _ => 0,
    };
    let (hours, rest) = (millis / 3_600_000, millis % 3_600_000);
    if hour_digits > 0 || hours > 0 {
        let width = if hour_digits == 0 { 2 } else { hour_digits };
        out.extend_from_slice(format!("{hours:0width$}:").as_bytes());
    }
    let (minutes, seconds) = (rest / 60_000, rest / 1_000 % 60);
    out.extend_from_slice(
        format!("{minutes:02}:{seconds:02}{point}{:03}", rest % 1_000).as_bytes(),
    );
}

/// Whether what a cue says is dialogue, a line at a time.
#[derive(Default)]
struct CueText {
    ended: bool,
    dialogue: bool,
    sound: bool,
    /// The bracket a sound opened on an earlier line.
    open: Option<u8>,
}

impl CueText {
    fn read(&mut self, line: &[u8]) {
        let mut rest = line.trim_ascii();
        self.ended |= rest.is_empty();
        if self.ended {
            return;
        }
        while let Some(&first) = rest.first() {
            if let Some(close) = self.open {
                let Some(at) = rest.iter().position(|&byte| byte == close) else {
                    return;
                };
                self.open = None;
                rest = &rest[at + 1..];
                continue;
            }
            let skipped = match first {
                b'<' => rest.iter().position(|&byte| byte == b'>'),
                b'{' => rest.iter().position(|&byte| byte == b'}'),
                b'[' | b'(' => {
                    self.open = Some(if first == b'[' { b']' } else { b')' });
                    self.sound = true;
                    Some(0)
                }
                b'-' | b' ' | b'\t' => Some(0),
                _ if [&b"\xe2\x99\xaa"[..], b"\xe2\x99\xab", b"#"]
                    .iter()
                    .any(|note| rest.starts_with(note)) =>
                {
                    // The rest of the line is sung.
                    self.sound = true;
                    return;
                }
                _ => None,
            };
            let Some(skipped) = skipped else {
                self.dialogue = true;
                return;
            };
            rest = &rest[skipped + 1..];
        }
    }

    fn kind(&self) -> CueKind {
        if self.sound && !self.dialogue {
            CueKind::Sound
        } else {
            CueKind::Dialogue
        }
    }
}
