use std::cell::Cell;

use crate::subtitle_sync::*;

/// When lines start in a made-up film: 0.8 to 7 s apart, the same for the same seed.
fn film(seed: u64, minutes: f64) -> Vec<f64> {
    let mut state = seed;
    let mut at = 25.0;
    let mut starts = Vec::new();
    while at < minutes * 60.0 {
        starts.push(at);
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        at += 0.8 + 6.2 * (state >> 40) as f64 / (1u64 << 24) as f64;
    }
    starts
}

fn track(starts: impl IntoIterator<Item = f64>) -> CueTrack {
    let time = |secs: f64| Micros::from_secs(secs).unwrap();
    let cues = starts.into_iter().map(|start| Cue {
        span: Span {
            start: time(start),
            end: time(start + 0.7),
        },
        kind: CueKind::Dialogue,
    });
    CueTrack::new(cues.collect()).unwrap()
}

fn compare(reference: &CueTrack, subject: &CueTrack) -> Verdict {
    align(reference, subject, &|| false)
}

/// Where the map puts lines starting at these times.
fn placed(verdict: &Verdict, starts: &[f64]) -> Vec<Span> {
    let Verdict::Aligned { map, .. } = verdict else {
        panic!("not aligned: {verdict:?}");
    };
    let spans: Vec<Span> = track(starts.iter().copied())
        .cues()
        .iter()
        .map(|cue| cue.span)
        .collect();
    map.place(&spans)
}

fn assert_lands(verdict: &Verdict, from: &[f64], to: &[f64]) {
    for (span, to) in placed(verdict, from).iter().zip(to) {
        let start = span.start.secs();
        assert!((start - to).abs() < 0.1, "{start} should be {to}");
    }
}

/// A chance of speech every 100 ms, from lines that each last 0.7 s.
fn speech(starts: &[f64], heard: impl Fn(f64) -> bool) -> SpeechActivity {
    let steps = (starts.last().unwrap() * 10.0) as usize + 20;
    let mut levels = vec![0.05; steps];
    for start in starts {
        let step = (start * 10.0) as usize;
        levels[step..step + 7].fill(0.9);
    }
    let levels = levels.into_iter().enumerate();
    let heard = levels.map(|(i, p)| heard(i as f64 / 10.0).then_some(p));
    SpeechActivity::new(Micros(100_000), heard.collect()).unwrap()
}

#[test]
fn a_late_subtitle_is_moved_back() {
    let film = film(1, 45.0);
    let late: Vec<f64> = film.iter().map(|at| at + 3.2).collect();
    let verdict = compare(&track(film.clone()), &track(late.clone()));
    assert_lands(&verdict, &late, &film);
}

#[test]
fn every_common_speed_is_found_exactly() {
    let film = film(2, 45.0);
    for (num, den) in [
        (1_000, 1_001),
        (1_001, 1_000),
        (24, 25),
        (25, 24),
        (960, 1_001),
        (1_001, 960),
    ] {
        let rate = Rate::new(num, den).unwrap();
        let written: Vec<f64> = film.iter().map(|at| (at - 1.5) / rate.as_f64()).collect();
        let verdict = compare(&track(film.clone()), &track(written.clone()));
        assert_lands(&verdict, &written, &film);
        let Verdict::Aligned { map, .. } = verdict else {
            unreachable!()
        };
        assert_eq!(map.segments()[0].rate, rate);
    }
}

#[test]
fn a_right_subtitle_is_left_alone() {
    let film = film(3, 45.0);
    let verdict = compare(&track(film.clone()), &track(film));
    assert_eq!(verdict, Verdict::AlreadyRight);
}

#[test]
fn a_subtitle_right_up_to_a_missing_scene_is_mended_after_it() {
    let written = film(4, 60.0);
    let cut = |at: f64| match at {
        ..1_800.0 => Some(at),
        1_800.0..1_860.0 => None,
        _ => Some(at - 60.0),
    };
    let film: Vec<f64> = written.iter().copied().filter_map(cut).collect();
    let verdict = compare(&track(film), &track(written.clone()));
    let placed = placed(&verdict, &written);
    let mut wrong = 0;
    for (span, belongs) in placed.iter().zip(written.iter().copied().map(cut)) {
        let hidden = span.start == span.end;
        wrong += usize::from(match belongs {
            Some(at) => hidden || (span.start.secs() - at).abs() > 0.1,
            None => !hidden,
        });
    }
    // The line on either side of the cut may go either way.
    assert!(wrong <= 2, "{wrong} lines wrong");
    assert!(placed.windows(2).all(|two| two[0].end <= two[1].start));
}

/// The speed is found from lines that only match on one side of the cut at a time.
#[test]
fn a_subtitle_at_another_speed_with_a_missing_scene_is_mended() {
    let whole = film(4, 60.0);
    let cut = |at: f64| match at {
        ..1_800.0 => Some(at),
        1_800.0..1_860.0 => None,
        _ => Some(at - 60.0),
    };
    let film: Vec<f64> = whole.iter().copied().filter_map(cut).collect();
    for (num, den) in [(25, 24), (960, 1_001)] {
        let rate = Rate::new(num, den).unwrap();
        let written: Vec<f64> = whole.iter().map(|at| at / rate.as_f64()).collect();
        let verdict = compare(&track(film.clone()), &track(written.clone()));
        let placed = placed(&verdict, &written);
        let wrong = placed.iter().zip(whole.iter().copied().map(cut));
        let wrong = wrong.filter(|(span, belongs)| {
            let hidden = span.start == span.end;
            match belongs {
                Some(at) => hidden || (span.start.secs() - at).abs() > 0.1,
                None => !hidden,
            }
        });
        assert!(wrong.count() <= 2, "{num}/{den}: {verdict:?}");
        let Verdict::Aligned { map, .. } = verdict else {
            unreachable!()
        };
        assert_eq!(map.segments().len(), 2);
        assert!(map.segments().iter().all(|segment| segment.rate == rate));
    }
}

#[test]
fn another_film_is_left_alone() {
    let verdict = compare(&track(film(5, 45.0)), &track(film(6, 45.0)));
    assert_eq!(verdict, Verdict::Unsure(Reason::NoMatch));
}

#[test]
fn an_episode_that_shares_its_opening_is_left_alone() {
    let (ours, theirs) = (film(7, 45.0), film(8, 45.0));
    let opening = ours.iter().filter(|at| **at < 240.0).map(|at| at + 5.0);
    let rest = theirs.iter().copied().filter(|at| *at > 250.0);
    let verdict = compare(&track(opening.chain(rest)), &track(ours));
    assert!(matches!(verdict, Verdict::Unsure(_)), "{verdict:?}");
}

#[test]
fn lines_at_an_even_pace_fit_in_too_many_places() {
    let steady = |from: f64| track((0..900).map(|i| from + f64::from(i) * 3.0));
    let verdict = compare(&steady(20.0), &steady(21.0));
    assert!(matches!(verdict, Verdict::Unsure(_)), "{verdict:?}");
}

#[test]
fn a_few_signs_are_not_enough_on_either_side() {
    let film = film(9, 90.0);
    let signs = || track(film.iter().copied().step_by(30));
    assert_eq!(
        compare(&track(film.clone()), &signs()),
        Verdict::Unsure(Reason::SparseSubtitle)
    );
    assert_eq!(
        compare(&signs(), &track(film.clone())),
        Verdict::Unsure(Reason::SparseReference)
    );
}

#[test]
fn evidence_says_how_much_of_the_film_was_read() {
    let film = film(10, 90.0);
    let late: Vec<f64> = film.iter().map(|at| at + 3.0).collect();
    let read = track(film.iter().copied().filter(|at| *at < 1_200.0));
    let verdict = compare(&read, &track(late));
    let Verdict::Aligned {
        confidence,
        evidence,
        ..
    } = verdict
    else {
        panic!("not aligned: {verdict:?}");
    };
    assert_eq!(confidence, Confidence::Provisional);
    assert!((1_000.0..1_201.0).contains(&evidence.until.secs()));
    assert!((0.1..0.4).contains(&evidence.coverage));
}

#[test]
fn a_subtitle_right_so_far_is_not_called_right_throughout() {
    let film = film(10, 90.0);
    let read = track(film.iter().copied().filter(|at| *at < 1_800.0));
    assert_eq!(
        compare(&read, &track(film)),
        Verdict::Unsure(Reason::TooLittle)
    );
}

#[test]
fn a_map_for_the_whole_film_is_no_longer_provisional() {
    let film = film(14, 45.0);
    let late: Vec<f64> = film.iter().map(|at| at + 3.0).collect();
    let Verdict::Aligned {
        confidence,
        evidence,
        ..
    } = compare(&track(film), &track(late))
    else {
        panic!("not aligned");
    };
    assert_eq!(confidence, Confidence::Strong);
    assert!(evidence.coverage > 0.95);
}

/// Which half-minutes a line falls in moves with the subtitle, and must not decide.
#[test]
fn a_short_film_is_repaired_whichever_windows_its_lines_fall_in() {
    for seed in 20..23 {
        let film = film(seed, 5.0);
        for late in 1..=10 {
            let late: Vec<f64> = film.iter().map(|at| at + f64::from(late)).collect();
            let verdict = compare(&track(film.clone()), &track(late.clone()));
            assert_lands(&verdict, &late, &film);
        }
    }
}

/// The words of a song, which the film's own subtitle has at other times or not at all.
fn song(seed: u64, from: f64) -> impl Iterator<Item = f64> {
    let lines = film(seed, 3.0).into_iter().map(|at| at - 25.0);
    lines.filter(|at| *at < 95.0).map(move |at| at + from)
}

#[test]
fn an_opening_or_ending_song_does_not_rule_out_an_episode() {
    for seed in 14..17 {
        let film = film(seed, 24.0);
        let body = |from: f64, until: f64| {
            let kept = film.iter().copied();
            kept.filter(move |at| (from..until).contains(at))
        };
        let late = |lines: Vec<f64>| lines.into_iter().map(|at| at + 3.0).collect::<Vec<_>>();
        let opening: Vec<f64> = song(seed + 20, 17.0).chain(body(120.0, 1e9)).collect();
        let ending: Vec<f64> = body(0.0, 1_330.0).chain(song(seed + 20, 1_332.0)).collect();
        for lines in [opening, ending] {
            let written = late(lines.clone());
            let verdict = compare(&track(film.clone()), &track(written.clone()));
            assert_lands(&verdict, &written, &lines);
        }
    }
}

#[test]
fn a_stretch_that_belongs_elsewhere_is_never_moved_with_the_rest() {
    let film = film(15, 24.0);
    let last = film.len() - 40;
    let extra = |i: usize| if i < last { 3.0 } else { 23.0 };
    let written: Vec<f64> = film
        .iter()
        .enumerate()
        .map(|(i, at)| at + extra(i))
        .collect();
    match compare(&track(film.clone()), &track(written.clone())) {
        Verdict::Unsure(_) => {}
        verdict => {
            let placed = placed(&verdict, &written);
            let wrong = placed.iter().zip(&film);
            let wrong = wrong.filter(|(span, at)| (span.start.secs() - *at).abs() > 0.1);
            assert!(wrong.count() <= 2, "{verdict:?}");
        }
    }
}

#[test]
fn speech_heard_through_part_of_the_film_is_enough() {
    let film = film(11, 60.0);
    let late: Vec<f64> = film.iter().map(|at| at + 4.0).collect();
    let heard = speech(&film, |at| !(600.0..1_500.0).contains(&at));
    let verdict = align_speech(&heard, &track(late.clone()), &|| false);
    assert_lands(&verdict, &late, &film);
}

#[test]
fn silence_says_nothing() {
    let film = film(12, 60.0);
    let subject = track(film.clone());
    for activity in [
        speech(&film, |_| false),
        SpeechActivity::new(Micros(100_000), vec![Some(0.0); 36_000]).unwrap(),
        SpeechActivity::new(Micros(100_000), Vec::new()).unwrap(),
    ] {
        let verdict = align_speech(&activity, &subject, &|| false);
        assert!(matches!(verdict, Verdict::Unsure(_)), "{verdict:?}");
    }
}

#[test]
fn activity_out_of_bounds_is_refused() {
    let step = Micros(100_000);
    let made = |step, heard| SpeechActivity::new(step, heard).unwrap_err();
    assert_eq!(made(Micros(0), Vec::new()), ActivityError::Step);
    for p in [f32::NAN, -0.1, 1.1] {
        assert_eq!(made(step, vec![Some(p)]), ActivityError::Probability);
    }
    let steps = (MAX_TIME.0 / step.0) as usize;
    assert_eq!(made(step, vec![None; steps + 1]), ActivityError::TooLong);
}

#[test]
fn a_search_stops_when_asked() {
    let film = film(13, 90.0);
    let asked = Cell::new(0);
    let verdict = align(&track(film.clone()), &track(film), &|| {
        asked.set(asked.get() + 1);
        asked.get() > 3
    });
    assert_eq!(verdict, Verdict::Unsure(Reason::Stopped));
    assert_eq!(asked.get(), 4);
}
