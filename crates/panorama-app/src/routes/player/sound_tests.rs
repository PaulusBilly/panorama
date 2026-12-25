//! Matching two real files by sound: real libmpv players, the party's real sessions and its
//! wire text between them. Played fast, so a minute of film takes about a second: what the
//! players hear is handed on in the film's own order and time, never the wall clock's.
use super::party::sound_of;
use crate::playback::model::HostEvent;
use panorama_core::{
    addons::Kind,
    party::{
        ConnId, Down, HostInput, HostOutput, HostSession, HostSettings, MemberInput, MemberOutput,
        MemberSession, PartyMedia, PartyRelease, SoundBatch, SoundFrame, SoundMatch, decode_down,
        decode_up, encode, transport::PartySecret,
    },
};
use panorama_mpv::{Mpv, MpvLibrary, Player, PlayerEvent, PlayerOptions};
use std::{
    f32::consts::TAU,
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};

const SPEED: f64 = 64.0;
/// Film seconds handed on at once, about what the app gets while a film plays at its own speed.
/// A host sends at most five seconds of prints for each batch it hears.
const BATCH: f64 = 0.5;
const GUEST: ConnId = ConnId(1);

fn player(library: &MpvLibrary, file: &Path, start: f64) -> (Player, Receiver<PlayerEvent>) {
    let extra = [("vo", "null"), ("ao", "null")].map(|(name, value)| (name.into(), value.into()));
    let mut player = library
        .create(PlayerOptions {
            wid: None,
            extra: extra.into(),
        })
        .unwrap();
    let events = player.events().unwrap();
    player.listen(true).unwrap();
    player.load_at(file.to_str().unwrap(), Some(start)).unwrap();
    (player, events)
}

/// What one player has heard that its side has not been told yet.
#[derive(Default)]
struct Heard {
    restarted: bool,
    frames: std::collections::VecDeque<SoundFrame>,
    until: f64,
}

impl Heard {
    fn take(&mut self, events: &Receiver<PlayerEvent>) {
        for event in events.try_iter() {
            assert!(
                !matches!(event, PlayerEvent::SoundUnavailable(_)),
                "{event:?}"
            );
            if let Some(batch) = sound_of(&HostEvent::Mpv(event)) {
                if batch.restarted {
                    self.frames.clear();
                    self.restarted = true;
                }
                self.until = batch.frames.last().map_or(self.until, |frame| frame.at);
                self.frames.extend(batch.frames);
            }
        }
    }

    /// Everything before `at` film seconds, if there is any.
    fn before(&mut self, at: f64) -> Option<SoundBatch> {
        let count = self.frames.partition_point(|frame| frame.at < at);
        (count > 0).then(|| SoundBatch {
            restarted: std::mem::take(&mut self.restarted),
            frames: self.frames.drain(..count).collect(),
        })
    }
}

/// Plays both files from `start` through `seconds` of film, and returns each thing matching
/// found with the film time it took. `None` without libmpv.
fn matched(
    host_file: &Path,
    guest_file: &Path,
    start: f64,
    seconds: f64,
) -> Option<Vec<(i64, SoundMatch)>> {
    // Keep the DLL loaded across successive pairs, as the app does.
    static LIBRARY: std::sync::OnceLock<MpvLibrary> = std::sync::OnceLock::new();
    let directory = std::env::var_os("PANORAMA_LIBMPV_DIR")?;
    let library = LIBRARY.get_or_init(|| Mpv::load_library(Some(Path::new(&directory))).unwrap());
    let (host_player, host_events) = player(library, host_file, start);
    let (guest_player, guest_events) = player(library, guest_file, start);
    let secret = PartySecret::from_hex(&"5".repeat(32)).unwrap();
    let mut host = HostSession::new("Alex".into(), secret.clone(), HostSettings::default());
    let mut guest = MemberSession::new("Sam".into(), secret);
    let mut found = Vec::new();

    // Runs what either side says to the other until neither has more to say.
    enum To {
        Host(HostInput),
        Guest(MemberInput),
    }
    let mut pump = |now: i64, first: To| {
        let mut queue = std::collections::VecDeque::from([first]);
        while let Some(next) = queue.pop_front() {
            match next {
                To::Host(input) => {
                    queue.extend(host.handle(now, input).into_iter().filter_map(|output| {
                        match output {
                            HostOutput::Send { msg, .. } => {
                                let msg: Down = decode_down(&encode(&msg)).unwrap();
                                Some(To::Guest(MemberInput::Down(msg)))
                            }
                            _ => None,
                        }
                    }))
                }
                To::Guest(input) => {
                    for output in guest.handle(now, input) {
                        match output {
                            MemberOutput::Send(up) => {
                                queue.push_back(To::Host(HostInput::Message {
                                    conn: GUEST,
                                    msg: decode_up(&encode(&up)).unwrap(),
                                }))
                            }
                            MemberOutput::Sound(sound) => found.push((now / 1_000, sound)),
                            _ => {}
                        }
                    }
                }
            }
        }
    };
    pump(
        0,
        To::Host(HostInput::Connected {
            conn: GUEST,
            remote: "guest".into(),
        }),
    );
    pump(0, To::Guest(MemberInput::Start));
    pump(
        0,
        To::Host(HostInput::SetMedia {
            media: PartyMedia {
                film_id: "tt1".into(),
                kind: Kind::Movie,
                video_id: "tt1".into(),
                title: "Film".into(),
                release: PartyRelease {
                    cached: None,
                    addon: "addon".into(),
                    torrent: None,
                    label: "Film 1080p".into(),
                    binge_group: None,
                    file_name: None,
                    file_size: None,
                },
                shared: None,
            },
            at: start,
            link: None,
        }),
    );
    pump(0, To::Guest(MemberInput::Listen(true)));

    let deadline = Instant::now() + Duration::from_secs(60 + seconds as u64 / 8);
    let (mut host_heard, mut guest_heard) = (Heard::default(), Heard::default());
    let (mut told, mut fast) = (0.0, false);
    while told < seconds {
        assert!(
            Instant::now() < deadline,
            "heard {} s and {} s of film",
            host_heard.until,
            guest_heard.until
        );
        host_heard.take(&host_events);
        guest_heard.take(&guest_events);
        // Not before both are heard: a fast player is far into the film by then.
        if !fast && host_heard.until > 0.0 && guest_heard.until > 0.0 {
            fast = true;
            for player in [&host_player, &guest_player] {
                player.set_property("speed", SPEED).unwrap();
            }
        }
        while told < seconds && start + told + BATCH <= host_heard.until.min(guest_heard.until) {
            told += BATCH;
            let now = (told * 1_000.0) as i64;
            if let Some(batch) = host_heard.before(start + told) {
                pump(now, To::Host(HostInput::Heard(batch)));
            }
            if let Some(batch) = guest_heard.before(start + told) {
                pump(now, To::Guest(MemberInput::Heard(batch)));
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Drop alone starts asynchronous cleanup. Finish before the files are removed.
    for player in [host_player, guest_player] {
        player
            .close()
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
    }
    Some(found)
}

/// A frequency inside each band the player measures, lowest first.
const TONES: [u32; 8] = [150, 330, 530, 790, 1140, 1600, 2250, 3200];

/// How loud `tone` is in the made-up film `seed` at `at`: it wanders five times a second.
fn loudness(seed: u32, tone: usize, at: f32) -> f32 {
    let draw = |cell: i32| {
        let mut x = (cell as u32)
            .wrapping_mul(0x9e37_79b9)
            .wrapping_add(seed.wrapping_mul(0x85eb_ca6b))
            .wrapping_add((tone as u32).wrapping_mul(0xc2b2_ae35));
        x = (x ^ (x >> 15)).wrapping_mul(0x2c1b_3c6d);
        x = (x ^ (x >> 12)).wrapping_mul(0x297a_2d39);
        ((x ^ (x >> 15)) & 0xffff) as f32 / 65_535.0
    };
    let place = at * 5.0 + tone as f32 * 0.4;
    let (cell, part) = (place.floor() as i32, place.fract());
    10.0f32.powf((draw(cell) * (1.0 - part) + draw(cell + 1) * part - 1.0) * 1.8)
}

/// Writes `seconds` of film `seed` as a WAV, `offset` seconds late, at its own sample rate,
/// channel count and volume, with hiss of its own.
fn film(path: &Path, seed: u32, offset: f32, rate: u32, channels: u16, volume: f32, seconds: u32) {
    // The tones are whole hertz, so one second of a sine holds every sample they need.
    let sine: Vec<f32> = (0..rate)
        .map(|index| (TAU * index as f32 / rate as f32).sin())
        .collect();
    let mut hiss = seed ^ rate;
    let mut samples = Vec::new();
    let mut levels = [0.0; 8];
    for index in 0..rate * seconds {
        let here = index as f32 / rate as f32;
        if index % 64 == 0 {
            levels = std::array::from_fn(|tone| loudness(seed, tone, here - offset));
        }
        // Plain loops: this runs unoptimized, ten million times.
        let mut sound = 0.0;
        for tone in 0..8 {
            sound += sine[(TONES[tone] * (index % rate) % rate) as usize] * levels[tone];
        }
        hiss = hiss.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = (hiss >> 16) as f32 / 65_536.0 - 0.5;
        let value = ((sound / 8.0 + noise * 0.02) * volume * 32_000.0) as i16;
        for _ in 0..channels {
            samples.extend(value.to_le_bytes());
        }
    }
    let frame = u32::from(channels) * 2;
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + samples.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    for field in [
        16,
        1 | u32::from(channels) << 16,
        rate,
        rate * frame,
        frame | 16 << 16,
    ] {
        wav.extend(field.to_le_bytes());
    }
    wav.extend(b"data");
    wav.extend((samples.len() as u32).to_le_bytes());
    wav.extend(samples);
    std::fs::write(path, wav).unwrap();
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("panorama-sound-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn two_real_files_are_matched_by_what_their_players_heard() {
    if std::env::var_os("PANORAMA_LIBMPV_DIR").is_none() {
        eprintln!("SKIPPED libmpv integration test: PANORAMA_LIBMPV_DIR is unset");
        return;
    }
    let scratch = Scratch::new();
    let file = |name: &str| scratch.0.join(name);
    let host = file("host.wav");
    let pairs = [(1.3, file("later.wav")), (-2.45, file("earlier.wav"))];
    let another = file("another.wav");
    std::thread::scope(|scope| {
        scope.spawn(|| film(&host, 1, 0.0, 48_000, 2, 0.9, 210));
        for (offset, guest) in &pairs {
            scope.spawn(move || film(guest, 1, *offset, 44_100, 1, 0.3, 210));
        }
        scope.spawn(|| film(&another, 2, 0.0, 44_100, 1, 0.3, 100));
    });
    // Each pair has its own players and sessions, so they can play side by side.
    std::thread::scope(|scope| {
        for (offset, guest) in &pairs {
            let host = &host;
            scope.spawn(move || {
                let found = matched(host, guest, 5.0, 195.0).unwrap();
                eprintln!("offset {offset}: {found:?}");
                let Some((_, SoundMatch::Matched(read))) = found.last() else {
                    panic!("{offset}: {found:?}");
                };
                assert!(
                    (read.seconds() - f64::from(*offset)).abs() <= 0.04,
                    "{offset}: {found:?}"
                );
                let likely = SoundMatch::Likely(*read);
                assert!(found.iter().any(|(_, sound)| *sound == likely), "{found:?}");
            });
        }
        // Another film altogether.
        scope.spawn(|| {
            let found = matched(&host, &another, 5.0, 85.0).unwrap();
            eprintln!("another film: {found:?}");
            assert!(
                !found.iter().any(|(_, sound)| matches!(
                    sound,
                    SoundMatch::Likely(_) | SoundMatch::Matched(_)
                )),
                "{found:?}"
            );
        });
    });
}

/// Two files of one's own: `PANORAMA_SOUND_HOST` and `PANORAMA_SOUND_GUEST`, from
/// `PANORAMA_SOUND_START` for `PANORAMA_SOUND_SECONDS`, which both must last. Prints what
/// matching found and when.
#[test]
#[ignore = "needs two files to compare"]
fn match_two_files() {
    let file = |name| {
        let path = PathBuf::from(std::env::var_os(name).expect(name));
        assert!(path.is_file(), "{name} names no file");
        path
    };
    let number = |name, or| std::env::var(name).map_or(or, |text| text.parse().unwrap());
    let found = matched(
        &file("PANORAMA_SOUND_HOST"),
        &file("PANORAMA_SOUND_GUEST"),
        number("PANORAMA_SOUND_START", 0.0),
        number("PANORAMA_SOUND_SECONDS", 120.0),
    );
    for (at, sound) in found.expect("needs PANORAMA_LIBMPV_DIR") {
        println!("{at:>4} s  {sound:?}");
    }
}
