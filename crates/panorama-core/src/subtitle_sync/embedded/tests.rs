use super::*;
use crate::subtitle_sync::{Document, Verdict, align};
use proptest::prelude::*;
use std::cell::Cell;

/// Reads `file` as a film of `size` whose other bytes nobody has, and counts what was asked for.
fn index(file: &[u8]) -> Result<Vec<EmbeddedTrack>, Unreadable> {
    index_of(file, file.len() as u64, |_| true).0
}

fn index_of(
    file: &[u8],
    size: u64,
    held: impl Fn(u64) -> bool,
) -> (Result<Vec<EmbeddedTrack>, Unreadable>, u64) {
    let asked = Cell::new(0);
    let read = read_index_here(size, |range| {
        asked.set(asked.get() + range.end - range.start);
        held(range.start).then(|| {
            let mut bytes = vec![0; (range.end - range.start) as usize];
            let end = range.end.min(file.len() as u64);
            if range.start < end {
                let part = &file[range.start as usize..end as usize];
                bytes[..part.len()].copy_from_slice(part);
            }
            Bytes::from(bytes)
        })
    });
    (read, asked.get())
}

/// More films at once than there are blocking threads, each needing one more to fetch its bytes.
/// Reading that held a thread while it waited would never end.
#[test]
fn reading_many_films_at_once_never_waits_for_a_blocking_thread_it_holds() {
    let film = matroska::Film::new(&[(2, 1_000, Some(400)), (2, 9_000, Some(400))]).write();
    let film = Bytes::from(film);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let read = || {
        let film = film.clone();
        async move {
            read_index(film.len() as u64, |range| {
                let part = film.slice(range.start as usize..range.end as usize);
                async { tokio::task::spawn_blocking(move || part).await.ok() }
            })
            .await
        }
    };
    let films = runtime.block_on(async {
        let reading = futures::future::join_all((0..8).map(|_| tokio::spawn(read())));
        tokio::time::timeout(std::time::Duration::from_secs(20), reading).await
    });
    // Left behind rather than waited for, or a deadlock would hang here instead of failing.
    runtime.shutdown_background();
    for tracks in films.expect("deadlocked") {
        assert_eq!(tracks.unwrap().unwrap()[0].cues.cues().len(), 2);
    }
}

fn millis(track: &EmbeddedTrack) -> Vec<(i64, i64)> {
    let cues = track.cues.cues().iter();
    cues.map(|cue| (cue.span.start.0 / 1000, cue.span.end.0 / 1000))
        .collect()
}

pub(crate) mod matroska {
    pub fn element(id: u32, content: &[u8]) -> Vec<u8> {
        let id = id.to_be_bytes();
        let mut bytes = id[id.iter().position(|b| *b != 0).unwrap()..].to_vec();
        bytes.extend((1u64 << 56 | content.len() as u64).to_be_bytes());
        bytes.extend(content);
        bytes
    }

    fn number(id: u32, number: u64) -> Vec<u8> {
        element(id, &number.to_be_bytes())
    }

    /// Track 1 is the picture, 2 and on the subtitles `extra` describes.
    pub struct Film {
        pub scale: u64,
        pub subtitles: Vec<(&'static str, Vec<u8>)>,
        /// Track, time and how long it shows.
        pub cues: Vec<(u64, u64, Option<u64>)>,
        pub seek_head: bool,
        /// Bytes of picture between the header and the index.
        pub picture: usize,
        /// The time of the first cluster, behind a checksum.
        pub opens: Option<u64>,
    }

    impl Film {
        pub fn new(cues: &[(u64, u64, Option<u64>)]) -> Self {
            Self {
                scale: 1_000_000,
                subtitles: vec![("S_TEXT/UTF8", vec![])],
                cues: cues.to_vec(),
                seek_head: true,
                picture: 300_000,
                opens: None,
            }
        }

        pub fn write(&self) -> Vec<u8> {
            let info = element(0x1549_A966, &number(0x2A_D7B1, self.scale));
            let mut tracks = element(
                0xAE,
                &[number(0xD7, 1), number(0x83, 1), element(0x86, b"V_AV1")].concat(),
            );
            for (at, (codec, extra)) in self.subtitles.iter().enumerate() {
                let described = [
                    number(0xD7, at as u64 + 2),
                    number(0x83, 17),
                    element(0x86, codec.as_bytes()),
                    extra.clone(),
                ];
                tracks.extend(element(0xAE, &described.concat()));
            }
            let tracks = element(0x1654_AE6B, &tracks);
            let mut cluster = self
                .opens
                .map(|at| [element(0xBF, &[0; 4]), number(0xE7, at)].concat())
                .unwrap_or_default();
            cluster.extend(vec![7; self.picture]);
            let cluster = element(0x1F43_B675, &cluster);
            let mut points = Vec::new();
            for (track, time, shows) in &self.cues {
                let mut position = [number(0xF7, *track), number(0xF1, 99)].concat();
                position.extend(shows.map(|shows| number(0xB2, shows)).unwrap_or_default());
                let point = [number(0xB3, *time), element(0xB7, &position)].concat();
                points.extend(element(0xBB, &point));
            }
            let cues = element(0x1C53_BB6B, &points);
            let head = |at: usize| {
                let seek = [
                    element(0x53AB, &0x1C53_BB6Bu32.to_be_bytes()),
                    number(0x53AC, at as u64),
                ];
                element(0x114D_9B74, &element(0x4DBB, &seek.concat()))
            };
            let front = [info, tracks].concat();
            let head = if self.seek_head {
                head(head(0).len() + front.len() + cluster.len())
            } else {
                vec![]
            };
            [
                element(0x1A45_DFA3, &element(0x4282, b"matroska")),
                element(0x1853_8067, &[head, front, cluster, cues].concat()),
            ]
            .concat()
        }
    }

    pub fn named(name: &str) -> Vec<u8> {
        element(0x536E, name.as_bytes())
    }

    pub fn language(id: u32, language: &str) -> Vec<u8> {
        element(id, language.as_bytes())
    }

    pub fn flag(id: u32) -> Vec<u8> {
        number(id, 1)
    }
}

mod mp4 {
    fn atom(kind: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let mut bytes = (content.len() as u32 + 8).to_be_bytes().to_vec();
        bytes.extend(kind);
        bytes.extend(content);
        bytes
    }

    fn words(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_be_bytes()).collect()
    }

    /// `samples` are ticks of a millisecond clock and a size in bytes. `edits` are a length on a
    /// clock of 600, where it plays from and how fast.
    pub fn write(
        kind: &[u8; 4],
        samples: &[(u32, u32)],
        edits: &[(u32, i32, u16)],
        in_front: bool,
    ) -> Vec<u8> {
        let table = |rows: Vec<u8>, head: &[u32]| [words(head), rows].concat();
        let sizes = samples.iter().flat_map(|(_, size)| size.to_be_bytes());
        let times = samples.iter().flat_map(|(lasts, _)| words(&[1, *lasts]));
        let count = samples.len() as u32;
        let samples = [
            atom(b"stsd", &[words(&[0, 1, 16]), kind.to_vec()].concat()),
            atom(b"stts", &table(times.collect(), &[0, count])),
            atom(b"stsz", &table(sizes.collect(), &[0, 0, count])),
        ];
        let clock = [words(&[0, 0, 0, 1000, 0]), vec![0x15, 0xC7, 0, 0]].concat();
        let media = [
            atom(b"mdhd", &clock),
            atom(b"hdlr", &[words(&[0, 0]), b"sbtl".to_vec()].concat()),
            atom(b"minf", &atom(b"stbl", &samples.concat())),
        ];
        let mut track = atom(b"tkhd", &words(&[0, 0, 0, 3, 0]));
        if !edits.is_empty() {
            let rows = edits.iter().flat_map(|(lasts, from, speed)| {
                let mut row = words(&[*lasts, *from as u32]);
                row.extend(speed.to_be_bytes());
                row.extend([0, 0]);
                row
            });
            let list = table(rows.collect(), &[0, edits.len() as u32]);
            track.extend(atom(b"edts", &atom(b"elst", &list)));
        }
        track.extend(atom(b"mdia", &media.concat()));
        let header = [
            atom(b"mvhd", &words(&[0, 0, 0, 600, 0])),
            atom(b"trak", &track),
        ];
        let header = atom(b"moov", &header.concat());
        let film = atom(b"mdat", &vec![7; 300_000]);
        let start = atom(b"ftyp", b"isom");
        if in_front {
            [start, header, film].concat()
        } else {
            [start, film, header].concat()
        }
    }
}

use matroska::{Film as Mkv, flag, language, named};

#[test]
fn a_matroska_index_gives_every_line_without_reading_the_film() {
    let mut film = Mkv::new(&[
        (1, 0, None),
        (2, 1_500, Some(2_000)),
        (1, 4_000, None),
        (2, 61_000, Some(750)),
    ]);
    film.picture = 5_000_000;
    let file = film.write();
    let (tracks, asked) = index_of(&file, file.len() as u64, |_| true);
    let tracks = tracks.unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].number, 2);
    assert_eq!(millis(&tracks[0]), [(1_500, 3_500), (61_000, 61_750)]);
    assert!(asked <= 3 * BLOCK, "asked for {asked}");
}

#[test]
fn times_follow_the_files_own_clock_and_first_picture() {
    let mut film = Mkv::new(&[
        (1, 5_000, None),
        (2, 6_000, Some(1_000)),
        (2, 4_000, Some(500)),
    ]);
    film.scale = 100_000;
    let tracks = index(&film.write()).unwrap();
    assert_eq!(millis(&tracks[0]), [(0, 0), (100, 200)]);
}

#[test]
fn times_count_from_the_first_cluster_rather_than_the_first_picture_listed() {
    // The index lists its first picture two seconds in.
    let mut film = Mkv::new(&[(1, 7_000, None), (2, 8_000, Some(500))]);
    assert_eq!(millis(&index(&film.write()).unwrap()[0]), [(1_000, 1_500)]);
    film.opens = Some(5_000);
    assert_eq!(millis(&index(&film.write()).unwrap()[0]), [(3_000, 3_500)]);
    film.opens = Some(0);
    assert_eq!(millis(&index(&film.write()).unwrap()[0]), [(8_000, 8_500)]);
}

#[test]
fn a_time_too_large_to_count_is_refused() {
    let mut film = Mkv::new(&[(2, u64::MAX, Some(500))]);
    film.scale = u64::MAX;
    assert_eq!(index(&film.write()), Err(Unreadable::Malformed));
    let mut film = Mkv::new(&[(2, 1, Some(500))]);
    (film.scale, film.opens) = (u64::MAX, Some(u64::MAX));
    assert_eq!(index(&film.write()), Err(Unreadable::Malformed));
}

#[test]
fn a_name_says_what_a_track_leaves_out_or_adds() {
    for part in [
        "Signs & Songs",
        "Foreign Parts Only",
        "Forced",
        "Español (Forzados)",
        "Français [FORCÉS]",
        "Karaoke",
    ] {
        assert!(names_a_part(part), "{part}");
    }
    for full in [
        "Dialogue + Signs & Songs",
        "Full Subtitles [Songs]",
        "English (Non-Forced)",
        "Designs by Ann",
        "Unsigned",
        "",
    ] {
        assert!(!names_a_part(full), "{full}");
    }
    for sounds in [
        "English SDH",
        "English [CC]",
        "HoH",
        "Hearing Impaired",
        "Hard of hearing",
    ] {
        assert!(names_sounds(sounds), "{sounds}");
    }
    for none in ["English", "Accent", "Success"] {
        assert!(!names_sounds(none), "{none}");
    }
    assert!(names_a_commentary("Director's Commentary"));
    assert!(!names_a_commentary("English"));
    let mut film = Mkv::new(&[(2, 1_000, Some(500))]);
    film.subtitles = vec![("S_TEXT/UTF8", named("English SDH"))];
    assert!(index(&film.write()).unwrap()[0].hearing_impaired);
}

#[test]
fn a_line_whose_length_is_missing_still_has_a_start() {
    let tracks = index(&Mkv::new(&[(2, 900, None), (2, 900, None)]).write()).unwrap();
    assert_eq!(millis(&tracks[0]), [(900, 900)], "one line, once");
}

#[test]
fn a_track_says_what_it_leaves_out() {
    let cue = |track| (track, 1_000, Some(500));
    let mut film = Mkv::new(&[cue(2), cue(3), cue(4), cue(5), cue(6), cue(7)]);
    film.subtitles = vec![
        ("S_TEXT/ASS", named("Signs & Songs")),
        ("S_TEXT/UTF8", flag(0x55AA)),
        ("S_TEXT/UTF8", named("Director's Commentary")),
        (
            "S_TEXT/UTF8",
            [flag(0x55AB), language(0x22_B59C, "eng")].concat(),
        ),
        (
            "S_TEXT/WEBVTT",
            [language(0x22_B59C, "por"), language(0x22_B59D, "pt-BR")].concat(),
        ),
        ("S_HDMV/PGS", vec![]),
    ];
    let tracks = index(&film.write()).unwrap();
    let whole: Vec<_> = tracks
        .iter()
        .filter(|track| track.covers_dialogue())
        .map(|track| {
            let language = track.language.as_deref();
            (track.number, language, track.hearing_impaired)
        })
        .collect();
    assert_eq!(tracks.len(), 5, "drawn subtitles are left out");
    assert_eq!(whole, [(5, Some("eng"), true), (6, Some("pt-BR"), false)]);
}

/// A film with each of these subtitles, and every `n`th line of the dialogue in it.
fn speaking(subtitles: &[(Vec<u8>, usize)]) -> Vec<EmbeddedTrack> {
    let spoken = speech(300);
    let mut cues: Vec<_> = subtitles
        .iter()
        .enumerate()
        .flat_map(|(at, (_, every))| {
            let lines = spoken.iter().step_by(*every);
            lines.map(move |(start, _)| (at as u64 + 2, *start, Some(500)))
        })
        .collect();
    cues.sort_by_key(|(_, at, _)| *at);
    let mut film = Mkv::new(&cues);
    film.subtitles = subtitles
        .iter()
        .map(|(extra, _)| ("S_TEXT/UTF8", extra.clone()))
        .collect();
    index(&film.write()).unwrap()
}

#[test]
fn the_reference_is_a_full_subtitle_and_rather_in_the_same_language() {
    let english = || language(0x22_B59C, "eng");
    let mut tracks = speaking(&[
        ([english(), flag(0x55AA)].concat(), 1),
        ([english(), flag(0x55AB)].concat(), 1),
        (english(), 1),
        (language(0x22_B59C, "ger"), 1),
    ]);
    let chosen = |tracks: &[EmbeddedTrack], language| -> Vec<(u64, bool)> {
        references(tracks, |other| other == language)
            .into_iter()
            .map(|(track, same)| (track.number, same))
            .collect()
    };
    assert_eq!(chosen(&tracks, "eng"), [(4, true), (3, true), (5, false)]);
    assert_eq!(chosen(&tracks, "ger")[0], (5, true));
    assert!(chosen(&tracks, "fre").iter().all(|(_, same)| !same));
    tracks.truncate(1);
    assert_eq!(chosen(&tracks, "eng"), [], "forced lines only");
}

#[test]
fn a_track_of_signs_that_does_not_say_so_never_stands_before_the_dialogue() {
    let tag = |code: &'static str| language(0x22_B59C, code);
    // One in five lines still comes often enough to look like dialogue by itself.
    let tracks = speaking(&[(tag("eng"), 5), (tag("jpn"), 1), (tag("eng"), 40)]);
    let chosen = references(&tracks, |other| other == "eng");
    let chosen: Vec<_> = chosen.iter().map(|(track, _)| track.number).collect();
    assert_eq!(chosen, [3]);
}

#[test]
fn at_most_three_references_are_tried() {
    let tracks = speaking(&[(vec![], 1), (vec![], 1), (vec![], 1), (vec![], 1)]);
    assert_eq!(references(&tracks, |_| true).len(), 3);
}

#[test]
fn a_table_of_contents_with_no_end_of_entries_is_soon_given_up_on() {
    let seek = |at: u64| {
        let position = matroska::element(0x53AC, &at.to_be_bytes());
        let id = matroska::element(0x53AB, &0x114D_9B74u32.to_be_bytes());
        matroska::element(0x4DBB, &[id, position].concat())
    };
    let table = |entries: u64| {
        let entries: Vec<u8> = (0..entries).flat_map(|n| seek(100 + n)).collect();
        let contents = matroska::element(0x114D_9B74, &entries);
        let header = matroska::element(0x1A45_DFA3, &matroska::element(0x4282, b"matroska"));
        [header, matroska::element(0x1853_8067, &contents)].concat()
    };
    let started = std::time::Instant::now();
    for entries in [1_000, 300_000] {
        assert_eq!(index(&table(entries)), Err(Unreadable::NoIndex));
    }
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn a_file_without_an_index_of_its_subtitles_is_refused() {
    let mut nowhere = Mkv::new(&[(2, 1_000, Some(500))]);
    nowhere.seek_head = false;
    assert_eq!(index(&nowhere.write()), Err(Unreadable::NoIndex));
    let pictures_only = Mkv::new(&[(1, 0, None), (1, 5_000, None)]);
    assert_eq!(index(&pictures_only.write()), Err(Unreadable::NoIndex));
    let mut none = Mkv::new(&[(1, 0, None)]);
    none.subtitles.clear();
    assert_eq!(index(&none.write()), Ok(vec![]));
    assert_eq!(index(&[0; 200]), Err(Unreadable::Format));
    assert_eq!(index(b"short"), Err(Unreadable::Format));
}

#[test]
fn bytes_nobody_has_are_never_made_up() {
    let film = Mkv::new(&[(2, 1_000, Some(500))]).write();
    let size = film.len() as u64;
    let (read, _) = index_of(&film, size, |at| at < BLOCK);
    assert_eq!(read, Err(Unreadable::NotHeld), "the end isn't held");
}

#[test]
fn an_mp4_header_gives_every_line_and_skips_the_gaps() {
    let samples = [(1_500, 2), (2_000, 40), (500, 2), (1_000, 12)];
    for in_front in [true, false] {
        let file = mp4::write(b"tx3g", &samples, &[], in_front);
        let tracks = index(&file).unwrap();
        assert_eq!(tracks[0].number, 3);
        assert_eq!(tracks[0].language.as_deref(), Some("eng"));
        assert_eq!(millis(&tracks[0]), [(1_500, 3_500), (4_000, 5_000)]);
    }
    let web = mp4::write(b"wvtt", &[(1_000, 8), (1_000, 60)], &[], true);
    assert_eq!(millis(&index(&web).unwrap()[0]), [(1_000, 2_000)]);
    let whole_files = mp4::write(b"stpp", &samples, &[], true);
    assert_eq!(index(&whole_files), Ok(vec![]));
}

#[test]
fn an_mp4_track_that_plays_later_or_from_inside_is_moved_and_a_cut_one_left_out() {
    let samples = [(1_000, 2), (1_000, 40)];
    let starts = |edits: &[(u32, i32, u16)]| {
        let tracks = index(&mp4::write(b"tx3g", &samples, edits, true)).unwrap();
        tracks.first().map(|track| millis(track)[0].0)
    };
    assert_eq!(starts(&[(1_200, 0, 1)]), Some(1_000));
    assert_eq!(starts(&[(300, -1, 1), (1_200, 0, 1)]), Some(1_500));
    assert_eq!(starts(&[(1_200, 400, 1)]), Some(600));
    assert_eq!(starts(&[(600, 0, 1), (600, 1_500, 1)]), None, "two parts");
    assert_eq!(starts(&[(1_200, 0, 2)]), None, "at another speed");
}

/// Lines at uneven gaps, as people speak.
fn speech(lines: u64) -> Vec<(u64, u64)> {
    let mut at = 20_000;
    let mut turn = 7u64;
    (0..lines)
        .map(|_| {
            turn = turn.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            at += 1_800 + (turn >> 33) % 7_000;
            (at, at + 1_200)
        })
        .collect()
}

#[test]
fn a_late_subtitle_is_repaired_by_the_films_own() {
    let spoken = speech(600);
    let cues: Vec<_> = spoken.iter().map(|(at, _)| (2, *at, None)).collect();
    let tracks = index(&Mkv::new(&cues).write()).unwrap();
    let stamp = |at: u64| {
        let (seconds, millis) = (at / 1000, at % 1000);
        let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
        format!("{hours:02}:{minutes:02}:{:02},{millis:03}", seconds % 60)
    };
    let written = |late: u64| {
        let lines = spoken.iter().enumerate().map(|(at, (start, end))| {
            let (start, end) = (stamp(start + late), stamp(end + late));
            format!("{}\n{start} --> {end}\nline\n\n", at + 1)
        });
        let document = Document::parse(lines.collect::<String>().into_bytes()).unwrap();
        align(&tracks[0].cues, document.track(), &|| false)
    };
    assert_eq!(written(0), Verdict::AlreadyRight);
    let Verdict::Aligned { map, .. } = written(3_000) else {
        panic!("not repaired");
    };
    let late = Span {
        start: Micros(63_000_000),
        end: Micros(64_000_000),
    };
    let placed = map.place(&[late])[0].start.0;
    assert!((placed - 60_000_000).abs() < 50_000, "{placed}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    /// Whatever a file says, reading it ends, within its limits and without a panic.
    #[test]
    fn a_damaged_file_is_only_refused(
        mkv in any::<bool>(),
        damage in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..12),
        cut in prop::option::of(any::<prop::sample::Index>()),
    ) {
        let mut film = Mkv::new(&[(1, 0, None), (2, 1_000, Some(400)), (2, 9_000, Some(400))]);
        film.picture = 40;
        let mut file = if mkv {
            film.write()
        } else {
            let mut file = mp4::write(b"tx3g", &[(900, 2), (800, 9)], &[(9, -1, 1), (9, 0, 1)], true);
            file.truncate(420);
            file
        };
        for (at, byte) in damage {
            let at = at.index(file.len());
            file[at] = byte;
        }
        if let Some(cut) = cut {
            file.truncate(cut.index(file.len()));
        }
        let (_, asked) = index_of(&file, file.len() as u64, |_| true);
        prop_assert!(asked <= MOST);
    }
}

/// Files from a real muxer, against the times that were muxed:
/// `cargo test -p panorama-core --lib real_muxer -- --ignored`, with ffmpeg on the path.
#[test]
#[ignore = "runs ffmpeg"]
fn files_from_a_real_muxer_give_the_times_put_in() {
    use std::process::Command;
    let folder = tempfile::tempdir().unwrap();
    let spoken = speech(400);
    let last = spoken.last().unwrap().1 / 1000 + 5;
    let stamp = |at: u64| {
        let (seconds, millis) = (at / 1000, at % 1000);
        format!(
            "{:02}:{:02}:{:02},{millis:03}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    };
    let lines = spoken.iter().enumerate().map(|(at, (start, end))| {
        format!(
            "{}\n{} --> {}\nLine {at}\n\n",
            at + 1,
            stamp(*start),
            stamp(*end)
        )
    });
    let subtitle = folder.path().join("film.srt");
    std::fs::write(&subtitle, lines.collect::<String>()).unwrap();
    for (name, codec, more) in [
        ("film.mkv", "srt", &[][..]),
        ("styled.mkv", "ass", &[]),
        ("film.mp4", "mov_text", &[]),
        ("front.mp4", "mov_text", &["-movflags", "+faststart"]),
    ] {
        let film = folder.path().join(name);
        let made = Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg(format!("testsrc2=size=128x72:rate=24:duration={last}"))
            .arg("-i")
            .arg(&subtitle)
            .args(["-c:v", "libx264", "-preset", "ultrafast", "-bf", "2"])
            .args(["-c:s", codec, "-metadata:s:s:0", "language=ind"])
            .args(more)
            .arg(&film)
            .status()
            .unwrap();
        assert!(made.success());
        let file = std::fs::read(&film).unwrap();
        let (tracks, asked) = index_of(&file, file.len() as u64, |_| true);
        let tracks = tracks.unwrap();
        assert_eq!(tracks.len(), 1, "{name}");
        assert_eq!(tracks[0].language.as_deref(), Some("ind"), "{name}");
        let found = millis(&tracks[0]);
        assert_eq!(found.len(), spoken.len(), "{name}");
        let worst = found.iter().zip(&spoken).map(|(found, spoken)| {
            let start = (found.0 - spoken.0 as i64).abs();
            start.max((found.1 - spoken.1 as i64).abs())
        });
        let worst = worst.max().unwrap();
        println!(
            "{name}: {} bytes, {asked} read, {worst} ms at worst",
            file.len()
        );
        // Styled subtitles only count hundredths.
        assert!(worst <= 10, "{name}: {worst} ms");
    }
}
