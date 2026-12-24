use crate::subtitle_sync::*;

const SRT: &str = "1\n00:00:01,000 --> 00:00:02,500\nHello\n\n2\n00:00:02,500 --> 00:00:04,000 X1:10\n<i>there</i>\n\n";

fn parse(text: impl AsRef<[u8]>) -> Document {
    Document::parse(text.as_ref().to_vec()).unwrap()
}

fn refused(text: impl AsRef<[u8]>) -> Refusal {
    Document::parse(text.as_ref().to_vec()).unwrap_err()
}

fn shift(millis: i64) -> TimingMap {
    speed(1, 1, millis)
}

fn speed(num: u32, den: u32, millis: i64) -> TimingMap {
    TimingMap::global(
        Rate::new(num, den).unwrap(),
        Micros::from_millis(millis).unwrap(),
    )
    .unwrap()
}

fn segment(from: i64, until: i64, offset: i64) -> Segment {
    Segment {
        from: Micros(from * 1_000),
        until: Micros(until.saturating_mul(1_000)),
        rate: Rate::ONE,
        offset: Micros(offset * 1_000),
    }
}

fn retimed(text: &str, map: &TimingMap) -> String {
    String::from_utf8(parse(text).retime(map)).unwrap()
}

/// Starts and ends in milliseconds, in the order of the file.
fn times(bytes: &[u8]) -> Vec<(i64, i64)> {
    let document = parse(bytes);
    let cues = document.track().cues();
    cues.iter()
        .map(|cue| (cue.span.start.0 / 1_000, cue.span.end.0 / 1_000))
        .collect()
}

#[test]
fn an_unchanged_map_gives_back_every_byte() {
    for text in [
        SRT.as_bytes(),
        SRT.replace('\n', "\r\n").as_bytes(),
        SRT.replace('\n', "\r").as_bytes(),
        format!("\u{feff}{SRT}").as_bytes(),
        SRT.trim_end().as_bytes(),
        // Odd but readable: short hours, a dot, no index, spaces around the arrow.
        b"0:00:01.000-->0:00:02.000\nHi\n\n\n\n 00:1:02,000   -->  00:1:03,000  \nBye",
        // Not UTF-8.
        b"1\n00:00:01,000 --> 00:00:02,000\nvoil\xe0\n",
        b"WEBVTT - title\nKind: captions\n\nNOTE a note\n\nintro\n00:01.000 --> 00:02.000 align:start line:0%\n<v Ann>Hi\n",
    ] {
        assert_eq!(parse(text).retime(&shift(0)), text);
    }
}

#[test]
fn a_shift_changes_only_the_times() {
    let expected = "1\r\n00:00:04,000 --> 00:00:05,500\r\nHello\r\n\r\n2\r\n00:00:05,500 --> 00:00:07,000 X1:10\r\n<i>there</i>\r\n\r\n";
    assert_eq!(retimed(&SRT.replace('\n', "\r\n"), &shift(3_000)), expected);
}

#[test]
fn a_stray_character_after_a_time_stays_and_rules_nothing_out() {
    let text =
        "1\n00:00:43,000 --> 00:00:45,000.\nHi\n\n2\n00:00:46,000 --> 00:00:47,000, X1:10\nHo\n";
    assert_eq!(
        retimed(text, &shift(1_000)),
        "1\n00:00:44,000 --> 00:00:46,000.\nHi\n\n2\n00:00:47,000 --> 00:00:48,000, X1:10\nHo\n"
    );
}

#[test]
fn decimals_count_whole_milliseconds_as_players_read_them() {
    let text = "1\n00:00:43,5 --> 00:00:45,0001\nHi\n\n2\n0:0:46.1500 --> 00:00:48,000\nHo\n";
    assert_eq!(times(text.as_bytes()), [(43_005, 45_001), (47_500, 48_000)]);
    assert_eq!(
        retimed(text, &shift(1_000)),
        "1\n00:00:44,005 --> 00:00:46,001\nHi\n\n2\n0:00:48.500 --> 00:00:49,000\nHo\n"
    );
}

#[test]
fn times_past_59_or_with_spaces_inside_move_with_the_rest() {
    let text = "1\n00:00:58,000 --> 00:00:60,000\nHi\n\n2\n00: 01: 05, 000 --> 00:01:75.500 X1:10\nHo\n\n3\n0:99:99,999 --> 01:40:40,000\nHa\n";
    assert_eq!(
        times(text.as_bytes()),
        [(58_000, 60_000), (65_000, 135_500), (6_039_999, 6_040_000)]
    );
    assert_eq!(
        retimed(text, &shift(1_000)),
        "1\n00:00:59,000 --> 00:01:01,000\nHi\n\n2\n00:01:06,000 --> 00:02:16.500 X1:10\nHo\n\n3\n1:40:40,999 --> 01:40:41,000\nHa\n"
    );
    // A space in front of a separator is one FFmpeg stops at.
    let text = "1\n00:00:01,000 --> 00:00:02,000\nHi\n\n2\n00:00:03,000 --> 00:00:04,000\nHo\n\n3\n00 :00:05,000 --> 00:00:06,000\nHa\n";
    assert_eq!(times(text.as_bytes()), [(1_000, 2_000), (3_000, 4_000)]);
    assert!(retimed(text, &shift(1_000)).contains("00 :00:05,000 --> 00:00:06,000"));
}

#[test]
fn a_line_that_ends_before_it_starts_keeps_doing_so() {
    let text = "1\n00:00:05,000 --> 00:00:04,000\nHi\n\n2\n00:00:06,000 --> 00:00:07,000\nHo\n";
    assert_eq!(times(text.as_bytes()), [(5_000, 5_000), (6_000, 7_000)]);
    assert_eq!(
        retimed(text, &shift(2_000)),
        "1\n00:00:07,000 --> 00:00:06,000\nHi\n\n2\n00:00:08,000 --> 00:00:09,000\nHo\n"
    );
}

#[test]
fn an_arrow_in_what_is_said_is_no_time() {
    let text = "1\n00:00:01,000 --> 00:00:02,000\nLeft --> right\n\n2\n00:00:03,000 --> 00:00:04,000\n-->\n";
    assert_eq!(times(text.as_bytes()), [(1_000, 2_000), (3_000, 4_000)]);
    assert!(retimed(text, &shift(1_000)).contains("Left --> right"));
}

#[test]
fn a_few_unreadable_times_stay_as_they_are_and_most_rule_the_file_out() {
    let good =
        |second: u32| format!("{second}\n00:00:0{second},000 --> 00:00:0{second},500\nHi\n\n");
    for bad in [
        "9\n00:00:09,000 --> soon\n[bang]\n\n",
        "9\n99:59:59,000 --> 99:59:59,999\n[bang]\n\n",
    ] {
        let text = [good(1), good(2), bad.to_owned(), good(3)].concat();
        let document = parse(&text);
        assert_eq!(document.track().cues().len(), 3);
        assert!(
            document
                .track()
                .cues()
                .iter()
                .all(|cue| cue.kind == CueKind::Dialogue),
            "its text belongs to no other line"
        );
        let moved = retimed(&text, &shift(1_000));
        assert!(moved.contains(bad), "{moved}");
        assert!(moved.contains("00:00:04,000 --> 00:00:04,500"));
    }
    let mostly = [good(1), "2\n00:00:09,000 --> soon\nHi\n\n".repeat(2)].concat();
    assert_eq!(refused(&mostly), Refusal::Malformed { line: 6 });
}

#[test]
fn utf_16_with_its_mark_becomes_utf_8() {
    let text = format!("\u{feff}{}", SRT.replace("Hello", "Voil\u{e0} \u{1f3ac}"));
    let little: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let big: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
    for bytes in [little, big] {
        let document = parse(bytes);
        assert_eq!(document.bytes(), text.as_bytes());
        let moved = String::from_utf8(document.retime(&shift(1_000))).unwrap();
        assert!(moved.starts_with("\u{feff}1\n00:00:02,000 --> 00:00:03,500\nVoil\u{e0}"));
    }
}

#[test]
fn a_moved_copy_opens_without_the_files_name() {
    let rest = "\nHi\n\n2\n00:00:03,000-->00:00:04,000\nHo\n";
    let moved = "\nHi\n\n2\n00:00:04,000-->00:00:05,000\nHo\n";
    for (first, opened) in [
        // No number, or something else in front.
        (
            "00:00:01,000 --> 00:00:02,000",
            "1\n00:00:02,000 --> 00:00:03,000",
        ),
        (
            "Made by me\n\n1\n00:00:01,000 --> 00:00:02,000",
            "1\n00:00:02,000 --> 00:00:03,000",
        ),
        (
            "\u{feff}\n1\n\n00:00:01,000 --> 00:00:02,000",
            "\u{feff}1\n00:00:02,000 --> 00:00:03,000",
        ),
        // No spaces around the arrow, or others.
        (
            "1\n00:00:01,000-->00:00:02,000",
            "1\n00:00:02,000 --> 00:00:03,000",
        ),
        (
            "1\n 00:00:01,000\t-->\t00:00:02,000. X1:1",
            "1\n00:00:02,000 --> 00:00:03,000. X1:1",
        ),
        // Already fine: left alone.
        (
            "\n7 x\r\n00:00:01,000  -->  00:00:02,000",
            "\n7 x\r\n00:00:02,000  -->  00:00:03,000",
        ),
    ] {
        assert_eq!(
            retimed(&format!("{first}{rest}"), &shift(1_000)),
            format!("{opened}{moved}"),
        );
    }
    // So far down that a player looking at the start of the file wouldn't see it.
    let below = format!(
        "{}1\n00:00:01,000 --> 00:00:02,000{rest}",
        "\n".repeat(1_100)
    );
    assert_eq!(
        retimed(&below, &shift(1_000)),
        format!("1\n00:00:02,000 --> 00:00:03,000{moved}"),
    );
}

#[test]
fn webvtt_gains_hours_only_when_it_needs_them() {
    let text = "WEBVTT\n\n59:58.000 --> 59:59.000 line:0\nHi\n\n1:00:01.000 --> 100:00.000\n";
    assert_eq!(refused(text), Refusal::Malformed { line: 6 });
    let text = "WEBVTT\n\n59:58.000 --> 59:59.000 line:0\nHi\n";
    assert_eq!(
        retimed(text, &shift(1_500)),
        "WEBVTT\n\n59:59.500 --> 01:00:00.500 line:0\nHi\n"
    );
}

#[test]
fn a_time_before_the_film_becomes_zero() {
    let moved = parse(SRT).retime(&shift(-2_000));
    assert_eq!(times(&moved), [(0, 500), (500, 2_000)]);
    let moved = parse(SRT).retime(&shift(-60_000));
    assert_eq!(times(&moved), [(0, 0), (0, 0)]);
}

#[test]
fn times_scale_before_they_shift_and_round_to_the_nearest_millisecond() {
    let text = "1\n00:16:40,000 --> 01:40:00,001\nHi\n";
    let moved = parse(text).retime(&speed(1_001, 1_000, -500));
    // 1,000 s runs 1 s longer; 6,000.001 s runs 6.000001 s longer.
    assert_eq!(times(&moved), [(1_000_500, 6_005_501)]);
}

#[test]
fn retiming_starts_from_the_original_each_time() {
    let document = parse(SRT);
    let once = document.retime(&shift(3_000));
    document.retime(&speed(25, 24, 700));
    assert_eq!(document.retime(&shift(3_000)), once);
    assert_eq!(document.bytes(), SRT.as_bytes());
}

#[test]
fn undoing_a_shift_gives_back_the_original() {
    // A tenth of a millisecond is lost to rounding here, but never more than one.
    for (num, den) in [(1, 1), (1_001, 1_000), (25, 24), (2, 1), (1, 2)] {
        let times = |bytes: Vec<u8>| parse(bytes).track().cues()[0].span.start.0;
        for start in (0..40_000_000).step_by(999_983) {
            let stamp = format!(
                "{:02}:{:02}:{:02},{:03}",
                start / 3_600_000,
                start / 60_000 % 60,
                start / 1_000 % 60,
                start % 1_000
            );
            let text = format!("1\n{stamp} --> {stamp}\nHi\n");
            let there = speed(num, den, 0);
            let back = speed(den, num, 0);
            if start * i64::from(num) / i64::from(den) > MAX_TIME.0 / 1_000 {
                continue;
            }
            let round = parse(parse(&text).retime(&there)).retime(&back);
            assert!((times(round) - start * 1_000).abs() <= 1_000, "{stamp}");
        }
    }
}

#[test]
fn overlapping_dialogue_still_overlaps() {
    let text = "1\n00:00:01,000 --> 00:00:05,000\nA\n\n2\n00:00:02,000 --> 00:00:03,000\nB\n\n3\n00:00:05,000 --> 00:00:06,000\nC\n";
    let moved = parse(text).retime(&speed(2, 1, 1_000));
    assert_eq!(
        times(&moved),
        [(3_000, 11_000), (5_000, 7_000), (11_000, 13_000)]
    );
}

#[test]
fn a_missing_scene_hides_its_lines_and_starts_no_overlap() {
    // Ten lines, one a second. The film lacks seconds 4 to 7.
    let text: String = (0..10)
        .map(|i| format!("{i}\n00:00:{i:02},000 --> 00:00:{i:02},900\nHi\n\n"))
        .collect();
    let map = TimingMap::new(vec![segment(0, 4_000, 0), segment(7_000, i64::MAX, -3_000)]).unwrap();
    let moved = parse(&text).retime(&map);
    let hidden = (4_000, 4_000);
    assert_eq!(
        times(&moved),
        [
            (0, 900),
            (1_000, 1_900),
            (2_000, 2_900),
            (3_000, 3_900),
            hidden,
            hidden,
            hidden,
            (4_000, 4_900),
            (5_000, 5_900),
            (6_000, 6_900)
        ]
    );
}

#[test]
fn a_line_that_runs_into_a_cut_ends_there() {
    let text = "1\n00:00:01,000 --> 00:00:05,000\nLong\n\n2\n00:00:06,000 --> 00:00:07,000\nNext\n";
    let map = TimingMap::new(vec![segment(0, 2_000, 0), segment(6_000, i64::MAX, -4_000)]).unwrap();
    assert_eq!(
        times(&parse(text).retime(&map)),
        [(1_000, 2_000), (2_000, 3_000)]
    );
}

#[test]
fn a_map_that_would_reorder_lines_is_refused() {
    let map = |segments| TimingMap::new(segments).unwrap_err();
    let back = vec![segment(0, 5_000, 0), segment(5_000, 9_000, -1_000)];
    assert_eq!(map(back), MapError::OutOfOrder);
    let twice = vec![segment(0, 5_000, 0), segment(4_000, 9_000, 2_000)];
    assert_eq!(map(twice), MapError::OutOfOrder);
    assert_eq!(map(Vec::new()), MapError::Empty);
    assert_eq!(
        map((0..9).map(|i| segment(i, i + 1, i)).collect()),
        MapError::TooMany
    );
    let far = TimingMap::global(Rate::ONE, Micros(-MAX_TIME.0 - 1));
    assert_eq!(far.unwrap_err(), MapError::OutOfRange);
}

#[test]
fn a_rate_past_double_or_half_speed_is_refused() {
    for (num, den) in [(0, 1), (1, 0), (0, 0), (201, 100), (1, 3), (u32::MAX, 1)] {
        assert_eq!(Rate::new(num, den), None, "{num}/{den}");
    }
    assert_eq!(Rate::new(24_000, 24_000), Some(Rate::ONE));
    assert!(Rate::new(u32::MAX, u32::MAX - 1).is_some());
}

#[test]
fn what_it_cannot_retime_safely_is_refused() {
    let cases: [(&[u8], Refusal); 14] = [
        (b"", Refusal::NoCues),
        (b"just some text\n", Refusal::NoCues),
        (b"WEBVTT\n\n", Refusal::NoCues),
        (b"{10}{40}Hello\n", Refusal::NoCues),
        (b"\xef\xbb\xbf[Script Info]\nTitle: x\n", Refusal::Ass),
        (
            b"WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:900000,LOCAL:00:00:00.000\n\n00:01.000 --> 00:02.000\nHi\n",
            Refusal::TimestampMap,
        ),
        (
            b"WEBVTT\n\n00:01.000 --> 00:02.000\nOne <00:01.500>two\n",
            Refusal::TimesInText,
        ),
        (b"1\x00\n\x000\x00", Refusal::Encoding),
        (
            b"1\n00:00:01,000 --> 00:00:02,000\nA\n\n2\n00:00:03,000 --> soon\nB\n",
            Refusal::Malformed { line: 6 },
        ),
        (
            b"1\n00:00:01,000 -> 00:00:02,000 --> 1\nA\n",
            Refusal::Malformed { line: 2 },
        ),
        (
            b"WEBVTT\n\n61:00.000 --> 62:00.000\nA\n",
            Refusal::Malformed { line: 3 },
        ),
        // SubRip has no times without hours.
        (
            b"1\n00:01,000 --> 00:02,000\nA\n",
            Refusal::Malformed { line: 2 },
        ),
        (
            b"1\n-00:00:01,000 --> 00:00:02,000\nA\n",
            Refusal::Malformed { line: 2 },
        ),
        (
            b"1\n00:00:01,000 --> 99:00:00,000\nA\n",
            Refusal::TimeRange,
        ),
    ];
    for (bytes, refusal) in cases {
        assert_eq!(refused(bytes), refusal, "{}", bytes.escape_ascii());
    }
}

#[test]
fn oversized_input_is_refused() {
    assert_eq!(refused(vec![b'\n'; MAX_BYTES + 1]), Refusal::TooLarge);
    let long = format!("{SRT}{}", "x".repeat(MAX_LINE + 1));
    assert_eq!(refused(long), Refusal::LongLine { line: 9 });
    let cue = "00:00:01,000 --> 00:00:02,000\n";
    assert!(Document::parse(cue.repeat(MAX_CUES).into_bytes()).is_ok());
    assert_eq!(refused(cue.repeat(MAX_CUES + 1)), Refusal::TooManyCues);
}

#[test]
fn damaged_files_never_panic() {
    let source = format!("\u{feff}WEBVTT\n\n{}", SRT.replace(',', "."));
    let map = speed(1_001, 960, -1_700);
    for from in 0..source.len() {
        for to in [0, 1, b'\n', b'-', b'>', b':', b'9', 0xff] {
            let mut bytes = source.clone().into_bytes();
            bytes[from] = to;
            for bytes in [bytes[from..].to_vec(), bytes] {
                if let Ok(document) = Document::parse(bytes.clone()) {
                    assert_eq!(document.retime(&shift(0)), bytes);
                    document.retime(&map);
                }
            }
        }
    }
}

#[test]
fn sounds_and_songs_are_told_from_dialogue() {
    let kinds = |text: &str| -> Vec<CueKind> {
        let text = format!(
            "1\n00:00:01,000 --> 00:00:02,000\n{text}\n\n2\n00:00:03,000 --> 00:00:04,000\nHi\n"
        );
        let document = parse(text);
        let cues = document.track().cues();
        cues.iter().map(|cue| cue.kind).collect()
    };
    for sound in [
        "[door slams]",
        "(SIGHS)",
        "- [knocking]\n- [sighs]",
        "[a long\nsound]",
        "<i>[wind]</i>",
        "{\\an8}(MUSIC)",
        "♪ La la la ♪",
    ] {
        assert_eq!(kinds(sound), [CueKind::Sound, CueKind::Dialogue], "{sound}");
    }
    for line in ["Hi [laughs]", "[Ann] Hi", "(SIGHS)\nNo.", "MARY: Hi", "12"] {
        assert_eq!(
            kinds(line),
            [CueKind::Dialogue, CueKind::Dialogue],
            "{line}"
        );
    }
}
