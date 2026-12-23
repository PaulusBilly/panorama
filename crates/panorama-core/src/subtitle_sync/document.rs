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
    /// Each cue's start and end, in the order of the file.
    stamps: Vec<[Range<usize>; 2]>,
    spans: Vec<Span>,
    track: CueTrack,
}

impl Document {
    pub fn parse(bytes: Vec<u8>) -> Result<Self, Refusal> {
        if bytes.len() > MAX_BYTES {
            return Err(Refusal::TooLarge);
        }
        let body = if bytes.starts_with(BOM) { BOM.len() } else { 0 };
        let format = format(&bytes[body..])?;

        let mut stamps = Vec::new();
        let mut cues: Vec<Cue> = Vec::new();
        let mut text = CueText::default();
        for (number, range) in lines(&bytes, body).enumerate() {
            let line = &bytes[range.clone()];
            let number = number + 1;
            if line.len() > MAX_LINE {
                return Err(Refusal::LongLine { line: number });
            }
            if !contains(line, b"-->") {
                if format == Format::Vtt {
                    if cues.is_empty() && line.starts_with(b"X-TIMESTAMP-MAP") {
                        return Err(Refusal::TimestampMap);
                    }
                    if has_time_tag(line) {
                        return Err(Refusal::TimesInText);
                    }
                }
                if let Some(cue) = cues.last_mut() {
                    text.read(line);
                    cue.kind = text.kind();
                }
                continue;
            }
            let (ranges, span) = timing(line, format).ok_or(Refusal::Malformed { line: number })?;
            if span.end < span.start {
                return Err(Refusal::Malformed { line: number });
            }
            if span.end > MAX_TIME {
                return Err(Refusal::TimeRange);
            }
            if cues.len() == MAX_CUES {
                return Err(Refusal::TooManyCues);
            }
            stamps.push(ranges.map(|r| range.start + r.start..range.start + r.end));
            cues.push(Cue {
                span,
                kind: CueKind::Dialogue,
            });
            text = CueText::default();
        }
        Ok(Self {
            spans: cues.iter().map(|cue| cue.span).collect(),
            track: CueTrack::new(cues)?,
            stamps,
            bytes,
        })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn track(&self) -> &CueTrack {
        &self.track
    }

    /// A copy timed by `map`. Every other byte stays, and so does a timestamp that doesn't move.
    /// A time before the film starts becomes zero.
    pub fn retime(&self, map: &TimingMap) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.bytes.len() + self.stamps.len());
        let mut copied = 0;
        let placed = map.place(&self.spans);
        for ((ranges, was), now) in self.stamps.iter().zip(&self.spans).zip(placed) {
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
            }
        }
        out.extend_from_slice(&self.bytes[copied..]);
        out
    }
}

fn millis(time: Micros) -> i64 {
    time.0.max(0).saturating_add(500) / 1_000
}

fn format(body: &[u8]) -> Result<Format, Refusal> {
    if body.contains(&0) || body.starts_with(b"\xff\xfe") || body.starts_with(b"\xfe\xff") {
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
        .is_some_and(|rest| rest.first().is_none_or(u8::is_ascii_whitespace));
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
            .is_some_and(|tag| stamp(tag, Format::Vtt).is_some())
    })
}

/// `start --> end`, with whatever settings follow.
fn timing(line: &[u8], format: Format) -> Option<([Range<usize>; 2], Span)> {
    let arrow = line.windows(3).position(|window| window == b"-->")?;
    let word = |from: usize, to: usize| {
        let start = from
            + line[from..to]
                .iter()
                .position(|b| !b.is_ascii_whitespace())?;
        let end = line[start..to]
            .iter()
            .position(u8::is_ascii_whitespace)
            .map_or(to, |at| start + at);
        Some(start..end)
    };
    let start = word(0, arrow)?;
    if !line[start.end..arrow].trim_ascii().is_empty() {
        return None;
    }
    let mut end = word(arrow + 3, line.len())?;
    if format == Format::Srt {
        end.end = end.start + stamp_len(&line[end.clone()]);
    }
    let span = Span {
        start: stamp(&line[start.clone()], format)?,
        end: stamp(&line[end.clone()], format)?,
    };
    Some(([start, end], span))
}

/// The end time without what some files have straight after it, such as a full stop. Players show
/// those lines, so one doesn't rule out the file. A longer number stays, and is refused.
fn stamp_len(word: &[u8]) -> usize {
    let point = word.iter().position(|byte| matches!(byte, b',' | b'.'));
    let len = point.map_or(word.len(), |point| point + 4);
    match word.get(len) {
        Some(next) if !next.is_ascii_digit() => len,
        _ => word.len(),
    }
}

/// `hours:minutes:seconds` and three decimals. Only WebVTT may leave out the hours.
fn stamp(text: &[u8], format: Format) -> Option<Micros> {
    let digits = |part: &[u8], count: Range<usize>| -> Option<i64> {
        (count.contains(&part.len()) && part.iter().all(u8::is_ascii_digit))
            .then(|| part.iter().fold(0, |n, d| n * 10 + i64::from(d - b'0')))
    };
    let point = text.iter().rposition(|byte| match format {
        Format::Srt => matches!(byte, b',' | b'.'),
        Format::Vtt => *byte == b'.',
    })?;
    let millis = digits(&text[point + 1..], 3..4)?;
    let mut parts = text[..point].rsplit(|&byte| byte == b':');
    let seconds = digits(parts.next()?, 1..3)?;
    let minutes = digits(parts.next()?, 1..3)?;
    let hours = match parts.next() {
        Some(hours) => digits(hours, 1..4)?,
        None if format == Format::Vtt => 0,
        None => return None,
    };
    if parts.next().is_some() || seconds > 59 || minutes > 59 {
        return None;
    }
    Micros::from_millis(((hours * 60 + minutes) * 60 + seconds) * 1_000 + millis)
}

/// Writes a time the way the one it replaces was written.
fn write_stamp(out: &mut Vec<u8>, was: &[u8], millis: i64) {
    let point = char::from(was[was.len() - 4]);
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
