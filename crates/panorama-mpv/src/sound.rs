//! Hears the film's decoded audio without touching it. A side branch of mpv's own filter
//! chain measures the loudness of eight speech-range bands every 50 ms and prints it, with the
//! frame's media time, to a loopback connection only this process reads. The audio itself
//! leaves the filter sample for sample as it came in, and is never written anywhere.
use crate::{PlayerEvent, SOUND_BANDS, SoundLevel};
use std::{
    hash::{BuildHasher, RandomState},
    io::{self, Read},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    thread,
    time::Duration,
};

pub(crate) const LABEL: &str = "@panorama-sound";
/// Everything is measured at this rate, so a timestamp counts samples of it.
const RATE: f64 = 8000.0;
/// Nothing waits on these levels, and mpv never waits on the reader: a quarter of a second of
/// them is a few kilobytes.
const POLL: Duration = Duration::from_millis(250);
/// Connections held at once. mpv has one open, or two for a moment around a seek.
const MAX_CONNECTIONS: usize = 4;
/// No line mpv prints comes near this.
const MAX_LINE: usize = 1024;

/// Where the filter reports to. It must outlive the filter: mpv opens the connection again
/// after every seek, and refuses the audio of a new file whose filter can't connect.
pub(crate) struct Tap {
    port: u16,
    token: String,
    stop: Arc<AtomicBool>,
}

impl Tap {
    pub(crate) fn start(updates: Sender<PlayerEvent>) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        // Random per process and per call, so another local program can't pass for mpv.
        let token = format!("{:016x}", RandomState::new().hash_one(port));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen, stopped) = (token.clone(), stop.clone());
        thread::Builder::new()
            .name("panorama-mpv-sound".into())
            .spawn(move || listen(&listener, &seen, &stopped, &updates))?;
        Ok(Self { port, token, stop })
    }

    /// The `af` entry. `asplit` hands the audio on as it is; the rest works on a mono copy.
    pub(crate) fn filter(&self) -> String {
        let Self { port, token, .. } = self;
        format!(
            "{LABEL}:lavfi=[asplit[out][copy];[copy]aresample=8000,\
             aformat=sample_fmts=fltp:channel_layouts=mono,\
             acrossover=split='250 420 650 950 1350 1900 2650':order=4th\
             [a][b][c][d][e][f][g][h];[a][b][c][d][e][f][g][h]amerge=inputs=8,\
             asetnsamples=n=400:p=0,\
             astats=metadata=1:reset=1:measure_overall=none:measure_perchannel=RMS_level,\
             ametadata=mode=add:key=tap:value={token},\
             ametadata=mode=print:direct=1:file='tcp\\://127.0.0.1\\:{port}',anullsink]"
        )
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

struct Connection {
    stream: TcpStream,
    buffer: Vec<u8>,
    report: Report,
    /// Nothing from it has been passed on yet.
    fresh: bool,
}

fn listen(listener: &TcpListener, token: &str, stop: &AtomicBool, updates: &Sender<PlayerEvent>) {
    let mut open: Vec<Connection> = Vec::new();
    while !stop.load(Ordering::Acquire) {
        while let Ok((stream, _)) = listener.accept() {
            if open.len() < MAX_CONNECTIONS && stream.set_nonblocking(true).is_ok() {
                open.push(Connection {
                    stream,
                    buffer: Vec::new(),
                    report: Report::default(),
                    fresh: true,
                });
            }
        }
        open.retain_mut(|connection| {
            let mut levels = Vec::new();
            let alive = connection.read(token, &mut levels);
            if !levels.is_empty() {
                let restarted = std::mem::take(&mut connection.fresh);
                let _ = updates.send(PlayerEvent::Sound { restarted, levels });
            }
            alive
        });
        thread::sleep(POLL);
    }
}

impl Connection {
    /// Takes what has arrived; `false` once the connection is over or isn't mpv's.
    fn read(&mut self, token: &str, levels: &mut Vec<SoundLevel>) -> bool {
        let mut chunk = [0; 4096];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => return false,
                Ok(count) => self.buffer.extend_from_slice(&chunk[..count]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return error.kind() == io::ErrorKind::WouldBlock,
            }
            let mut from = 0;
            while let Some(length) = self.buffer[from..].iter().position(|byte| *byte == b'\n') {
                let line = String::from_utf8_lossy(&self.buffer[from..from + length]);
                match self.report.line(&line, token) {
                    Line::Level(level) => levels.push(level),
                    Line::More => {}
                    Line::Foreign => return false,
                }
                from += length + 1;
            }
            self.buffer.drain(..from);
            if self.buffer.len() > MAX_LINE {
                return false;
            }
        }
    }
}

/// One printed frame: its `frame:` line, a line per band, then the token.
#[derive(Default)]
struct Report {
    at: Option<f64>,
    bands: [Option<f32>; SOUND_BANDS],
}

#[derive(Debug, PartialEq)]
enum Line {
    More,
    Level(SoundLevel),
    /// The token is wrong: this is not mpv.
    Foreign,
}

impl Report {
    fn line(&mut self, line: &str, token: &str) -> Line {
        if line.starts_with("frame:") {
            *self = Self {
                at: line
                    .split_once("pts:")
                    .and_then(|(_, rest)| rest.split_whitespace().next()?.parse::<i64>().ok())
                    .map(|pts| pts as f64 / RATE),
                ..Self::default()
            };
        } else if let Some((key, value)) = line.split_once('=') {
            if key == "tap" {
                if value != token {
                    return Line::Foreign;
                }
                let report = std::mem::take(self);
                let mut bands = [0.0; SOUND_BANDS];
                for (band, value) in bands.iter_mut().zip(report.bands) {
                    let Some(value) = value else {
                        return Line::More;
                    };
                    *band = value;
                }
                return report
                    .at
                    .map_or(Line::More, |at| Line::Level(SoundLevel { at, bands }));
            }
            let band = key
                .strip_prefix("lavfi.astats.")
                .and_then(|rest| rest.strip_suffix(".RMS_level"))
                .and_then(|channel| channel.parse::<usize>().ok()?.checked_sub(1))
                .and_then(|index| self.bands.get_mut(index));
            if let Some(band) = band {
                // Digital silence prints as `-inf`.
                *band = value.parse::<f32>().ok().filter(|value| !value.is_nan());
            }
        }
        Line::More
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, sync::mpsc};

    fn printed(pts: &str, token: &str) -> String {
        let mut text = format!("frame:3    pts:{pts}   pts_time:2.5\n");
        for band in 1..=SOUND_BANDS {
            text += &format!("lavfi.astats.{band}.RMS_level=-{band}.5\n");
        }
        text + &format!("tap={token}\n")
    }

    fn parse(text: &str) -> Vec<Line> {
        let mut report = Report::default();
        text.lines()
            .map(|line| report.line(line, "secret"))
            .filter(|line| *line != Line::More)
            .collect()
    }

    #[test]
    fn a_printed_frame_reads_as_its_media_time_and_bands() {
        let lines = parse(&printed("57600400", "secret"));
        let [Line::Level(level)] = lines.as_slice() else {
            panic!("{lines:?}")
        };
        assert_eq!(level.at, 7200.05, "exact hours into a film");
        assert_eq!(level.bands[0], -1.5);
        assert_eq!(level.bands[7], -8.5);
    }

    #[test]
    fn incomplete_or_foreign_frames_are_never_levels() {
        assert_eq!(parse(&printed("NOPTS", "secret")), []);
        assert_eq!(parse(&printed("8000", "other")), [Line::Foreign]);
        let missing = printed("8000", "secret").replace("astats.4", "astats.9");
        assert_eq!(parse(&missing), []);
        let silent = printed("8000", "secret").replace("-2.5", "-inf");
        assert!(matches!(
            parse(&silent).as_slice(),
            [Line::Level(level)] if level.bands[1] == f32::NEG_INFINITY
        ));
        assert_eq!(parse(&printed("8000", "secret").replace("-2.5", "nan")), []);
    }

    #[test]
    fn each_connection_starts_over_and_a_stranger_is_dropped() {
        let (updates, events) = mpsc::channel();
        let tap = Tap::start(updates).unwrap();
        let connect = || TcpStream::connect((Ipv4Addr::LOCALHOST, tap.port)).unwrap();
        let mut stranger = connect();
        stranger
            .write_all(printed("8000", "guess").as_bytes())
            .unwrap();
        for _ in 0..2 {
            let mut mpv = connect();
            for pts in ["8000", "8400"] {
                mpv.write_all(printed(pts, &tap.token).as_bytes()).unwrap();
            }
            let event = events.recv_timeout(Duration::from_secs(5)).unwrap();
            let PlayerEvent::Sound { restarted, levels } = event else {
                panic!("{event:?}")
            };
            assert!(restarted);
            assert_eq!(levels.first().unwrap().at, 1.0);
        }
        drop(tap);
    }
}
