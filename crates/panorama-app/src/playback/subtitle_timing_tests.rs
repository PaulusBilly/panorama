use super::*;
use crate::playback::subtitle_files::Desk;
use futures::{StreamExt, future::BoxFuture};
use panorama_core::{
    media::{
        MediaError,
        fetch::{FetchRequest, FetchResponse, MediaFetch, MediaSource},
    },
    subtitle_sync::{Cue, CueKind, Micros, Span},
};
use std::{
    cell::{Cell, RefCell},
    time::Duration,
};

/// What mpv was asked, and the sources it hands out.
#[derive(Default)]
struct Asked {
    log: RefCell<Vec<String>>,
    added: RefCell<Vec<Vec<u8>>>,
    refuses: Cell<Option<MpvError>>,
    /// Sources mpv is done with.
    forgotten: RefCell<Vec<u64>>,
}

const FIRST_COPY: u64 = 1_000;

impl Deck for Asked {
    fn select(&self, id: Option<i64>) -> Result<(), MpvError> {
        self.log.borrow_mut().push(format!("select {id:?}"));
        Ok(())
    }
    fn add(&self, text: &[u8], title: &str, lang: &str) -> Result<u64, MpvError> {
        if let Some(error) = self.refuses.take() {
            return Err(error);
        }
        self.log.borrow_mut().push(format!("add {title} {lang}"));
        let mut added = self.added.borrow_mut();
        assert!(
            !added.iter().any(|other| other == text),
            "same source twice"
        );
        added.push(text.to_vec());
        Ok(FIRST_COPY + added.len() as u64 - 1)
    }
    fn remove(&self, id: i64) -> Result<(), MpvError> {
        self.log.borrow_mut().push(format!("remove {id}"));
        Ok(())
    }
    fn forget(&self, source: u64) {
        self.forgotten.borrow_mut().push(source);
    }
}

impl Asked {
    fn take(&self) -> Vec<String> {
        self.log.take()
    }
}

fn track(id: i64, source: Option<u64>, selected: bool) -> Track {
    Track {
        id,
        kind: TrackKind::Subtitle,
        title: Some("OpenSubtitles".into()),
        lang: Some("ind".into()),
        codec: Some("subrip".into()),
        default: false,
        forced: false,
        external: source.is_some(),
        source,
        dolby_vision_profile: None,
        hearing_impaired: false,
        selected,
    }
}

fn file() -> SubtitleSource {
    SubtitleSource {
        url: "https://subs.invalid/a.srt?token=secret".parse().unwrap(),
        lang: "ind".into(),
        addon: "OpenSubtitles".into(),
    }
}

const LATER: Change = Change::Moved {
    millis: 5_000,
    speed: false,
};

fn later() -> TimingMap {
    TimingMap::global(Rate::ONE, Micros(5_000_000)).unwrap()
}

fn finished(result: Result<Vec<u8>, Timing>) -> impl FnOnce(Original) -> Option<Check> {
    let result = result.map(|text| Repaired {
        text,
        fix: Fix {
            change: LATER,
            held: Held::new(srt(0.0)),
            map: later(),
        },
    });
    |_| {
        Some(Check {
            job: Job(tokio::spawn(async { result })),
            stop: CancellationToken::new(),
        })
    }
}

/// Track 7 is the addon's file and shows; track 1 is the film's own.
fn opened(deck: &Asked) -> Timings {
    let mut timings = Timings::default();
    timings.added(70, file());
    timings.tracks(deck, vec![track(1, None, false), track(7, Some(70), false)]);
    timings.select(deck, Some(7)).unwrap();
    assert_eq!(deck.take(), ["select Some(7)"]);
    timings
}

async fn land(timings: &mut Timings, deck: &Asked) {
    tokio::task::yield_now().await;
    timings.poll(deck);
}

fn seen(tracks: &[Track]) -> Vec<(i64, bool)> {
    tracks
        .iter()
        .map(|track| (track.id, track.selected))
        .collect()
}

#[tokio::test]
async fn a_corrected_copy_shows_as_the_original_until_undone() {
    let deck = Asked::default();
    let mut timings = opened(&deck);
    timings.check(&deck, 7, finished(Ok(b"fixed".to_vec())));
    assert_eq!(timings.news().last(), Some(&(7, Some(Timing::Checking))));
    land(&mut timings, &deck).await;
    assert_eq!(deck.take(), ["add OpenSubtitles ind"]);
    assert_eq!(timings.news(), [], "not until mpv has it");

    let list = |shown: i64| {
        vec![
            track(1, None, false),
            track(7, Some(70), shown == 7),
            track(8, Some(FIRST_COPY), shown == 8),
        ]
    };
    assert_eq!(
        seen(&timings.tracks(&deck, list(7))),
        [(1, false), (7, true)]
    );
    assert_eq!(deck.take(), ["select Some(8)"]);
    assert_eq!(timings.news(), [(7, Some(Timing::Fixed(LATER)))]);
    // The switch landed: nothing changes for anyone else, and nothing is asked twice.
    assert_eq!(
        seen(&timings.tracks(&deck, list(8))),
        [(1, false), (7, true)]
    );
    assert_eq!(deck.take(), [""; 0]);

    // Away and back finds the corrected one again.
    timings.select(&deck, None).unwrap();
    timings.select(&deck, Some(7)).unwrap();
    assert_eq!(deck.take(), ["select None", "select Some(8)"]);

    assert_eq!(deck.forgotten.take(), [0; 0], "in use");
    timings.undo(&deck, 7);
    assert_eq!(deck.take(), ["select Some(7)", "remove 8"]);
    assert_eq!(deck.forgotten.take(), [FIRST_COPY]);
    assert_eq!(timings.news(), [(7, None)]);
}

#[tokio::test]
async fn a_track_the_viewer_left_is_corrected_without_switching_back_to_it() {
    let deck = Asked::default();
    let mut timings = opened(&deck);
    timings.check(&deck, 7, finished(Ok(b"fixed".to_vec())));
    land(&mut timings, &deck).await;
    timings.select(&deck, Some(1)).unwrap();
    deck.take();
    timings.tracks(
        &deck,
        vec![track(7, Some(70), false), track(8, Some(FIRST_COPY), false)],
    );
    assert_eq!(deck.take(), [""; 0]);
    timings.select(&deck, Some(7)).unwrap();
    assert_eq!(deck.take(), ["select Some(8)"]);
}

#[tokio::test]
async fn undo_while_the_copy_loads_takes_it_off_once() {
    let deck = Asked::default();
    let mut timings = opened(&deck);
    timings.check(&deck, 7, finished(Ok(b"fixed".to_vec())));
    land(&mut timings, &deck).await;
    timings.undo(&deck, 7);
    // Asked again before the first copy came: each has a source of its own.
    timings.check(&deck, 7, finished(Ok(b"fixed".to_vec())));
    land(&mut timings, &deck).await;
    deck.take();
    let first = || vec![track(7, Some(70), true), track(8, Some(FIRST_COPY), false)];
    assert_eq!(seen(&timings.tracks(&deck, first())), [(7, true)]);
    assert_eq!(seen(&timings.tracks(&deck, first())), [(7, true)]);
    assert_eq!(deck.take(), ["remove 8"]);
    assert_eq!(deck.forgotten.take(), [FIRST_COPY], "but not the second");
    // mpv may give the second one the number the first had.
    timings.tracks(
        &deck,
        vec![
            track(7, Some(70), true),
            track(8, Some(FIRST_COPY + 1), false),
        ],
    );
    assert_eq!(deck.take(), ["select Some(8)"]);
}

/// mpv's own source for the file the proxy serves, which only this module sees.
const SERVED: u64 = 71;

/// As `opened`, for a file that was downloaded and that the proxy serves, in a film that is
/// known by `film`.
fn opened_served(deck: &Asked, history: &SharedHistory, film: u8, text: Vec<u8>) -> Timings {
    let mut timings = Timings::default();
    timings.serving(SERVED, 70, file(), Some(Held::new(text)));
    timings.recognise(Known {
        history: history.clone(),
        film: [film; 32],
    });
    timings.tracks(deck, vec![track(7, Some(SERVED), false)]);
    timings.select(deck, Some(7)).unwrap();
    deck.take();
    timings
}

/// Polls until nothing is under way. Whether a copy was handed to mpv.
async fn copied(timings: &mut Timings, deck: &Asked) -> bool {
    loop {
        timings.poll(deck);
        if deck.take().iter().any(|asked| asked.starts_with("add")) {
            return true;
        }
        let mut repairs = timings.repairs.values();
        if !repairs.any(|repair| matches!(repair, Repair::Checking { .. })) {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// The copy last handed to mpv shows up in its list.
fn list_copy(timings: &mut Timings, deck: &Asked) {
    let source = FIRST_COPY + deck.added.borrow().len() as u64 - 1;
    timings.tracks(
        deck,
        vec![track(7, Some(SERVED), true), track(8, Some(source), false)],
    );
}

fn own_unread() -> std::future::Ready<Result<Vec<EmbeddedTrack>, Unreadable>> {
    std::future::ready(Err(Unreadable::NotHeld))
}

/// Has the served track corrected by the film's own, without a download.
async fn fix(timings: &mut Timings, deck: &Asked) {
    timings.check(deck, 7, |original| {
        let own = async { Ok(vec![film("eng")]) };
        Some(Check::start(async { None }, original, own))
    });
    assert!(copied(timings, deck).await);
    list_copy(timings, deck);
    assert!(matches!(
        timings.news().last(),
        Some((7, Some(Timing::Fixed(_))))
    ));
    deck.take();
}

#[tokio::test]
async fn a_served_file_keeps_the_source_everyone_knows_and_is_not_downloaded_again() {
    let deck = Asked::default();
    let mut timings = opened_served(&deck, &Default::default(), 1, srt(2.5));
    let list = timings.tracks(&deck, vec![track(7, Some(SERVED), true)]);
    assert_eq!(list[0].source, Some(70));
    assert_eq!(timings.original(SERVED), 70);
    assert!(!timings.failed(&deck, SERVED));
    fix(&mut timings, &deck).await;
    let moved = deck.added.borrow()[0].clone();
    let first = Document::parse(moved).unwrap().track().cues()[0].span;
    assert!((first.start.secs() - starts()[0]).abs() < 0.1);
}

#[tokio::test]
async fn a_film_opened_again_shows_its_corrected_subtitle_at_once() {
    let history = SharedHistory::default();
    let deck = Asked::default();
    fix(&mut opened_served(&deck, &history, 1, srt(2.5)), &deck).await;

    let deck = Asked::default();
    let mut again = opened_served(&deck, &history, 1, srt(2.5));
    assert!(copied(&mut again, &deck).await);
    assert_eq!(again.news(), [], "nothing to read before it shows");
    list_copy(&mut again, &deck);
    assert_eq!(deck.take(), ["select Some(8)"]);
    assert!(matches!(
        again.news()[..],
        [(7, Some(Timing::Fixed(Change::Moved { speed: false, .. })))]
    ));

    for (film, text) in [(2, srt(2.5)), (1, srt(3.5))] {
        let mut other = opened_served(&deck, &history, film, text);
        assert!(!copied(&mut other, &deck).await, "another film or file");
    }

    // One mpv fetched itself is corrected from what was kept of it.
    let deck = Asked::default();
    let mut direct = opened(&deck);
    direct.recognise(Known {
        history: history.clone(),
        film: [1; 32],
    });
    assert!(copied(&mut direct, &deck).await);
}

#[tokio::test]
async fn a_correction_made_before_the_film_was_known_is_kept_too() {
    let history = SharedHistory::default();
    let deck = Asked::default();
    let mut timings = opened_served(&deck, &history, 1, srt(2.5));
    let known = timings.known.take().unwrap();
    fix(&mut timings, &deck).await;
    timings.recognise(known);
    let deck = Asked::default();
    let mut again = opened_served(&deck, &history, 1, srt(2.5));
    assert!(copied(&mut again, &deck).await);
}

#[tokio::test]
async fn what_the_viewer_decided_is_not_corrected_again_unasked() {
    for by_undo in [true, false] {
        let history = SharedHistory::default();
        let deck = Asked::default();
        let mut timings = opened_served(&deck, &history, 1, srt(2.5));
        fix(&mut timings, &deck).await;
        if by_undo {
            timings.undo(&deck, 7);
        } else {
            timings.set_up(&deck, &delayed(0.5, true));
        }
        deck.take();
        assert!(!copied(&mut timings, &deck).await);

        let deck = Asked::default();
        let mut again = opened_served(&deck, &history, 1, srt(2.5));
        assert!(!copied(&mut again, &deck).await, "nor when opened again");
        // Asked, it needs neither the film nor a download.
        again.check(&deck, 7, |original| {
            Some(Check::start(async { None }, original, own_unread()))
        });
        assert!(copied(&mut again, &deck).await);
        list_copy(&mut again, &deck);
        let deck = Asked::default();
        let mut third = opened_served(&deck, &history, 1, srt(2.5));
        assert!(copied(&mut third, &deck).await, "wanted again");
    }
}

#[tokio::test]
async fn what_the_viewer_decided_before_the_film_was_known_holds_too() {
    for (by_undo, corrected_before) in [(true, true), (true, false), (false, true), (false, false)]
    {
        let history = SharedHistory::default();
        if corrected_before {
            let deck = Asked::default();
            fix(&mut opened_served(&deck, &history, 1, srt(2.5)), &deck).await;
        }
        let deck = Asked::default();
        let mut timings = opened_served(&deck, &history, 1, srt(2.5));
        let known = timings.known.take().unwrap();
        if !corrected_before {
            fix(&mut timings, &deck).await;
        }
        if by_undo {
            timings.undo(&deck, 7);
        } else {
            timings.set_up(&deck, &delayed(0.5, true));
        }
        timings.recognise(known);
        deck.take();
        assert!(!copied(&mut timings, &deck).await);

        let deck = Asked::default();
        let mut again = opened_served(&deck, &history, 1, srt(2.5));
        assert!(!copied(&mut again, &deck).await, "nor when opened again");
    }
}

#[tokio::test]
async fn a_correction_nobody_asked_for_fails_without_a_word() {
    let history = SharedHistory::default();
    let deck = Asked::default();
    fix(&mut opened_served(&deck, &history, 1, srt(2.5)), &deck).await;

    let deck = Asked::default();
    let mut again = opened_served(&deck, &history, 1, srt(2.5));
    assert!(copied(&mut again, &deck).await);
    assert!(again.failed(&deck, FIRST_COPY), "nobody else hears of it");
    assert_eq!(again.news(), []);
    assert_eq!(deck.forgotten.take(), [FIRST_COPY]);
    again.select(&deck, Some(7)).unwrap();
    assert_eq!(deck.take(), ["select Some(7)"], "the original still shows");
    assert!(!copied(&mut again, &deck).await, "nor is it tried again");
}

fn delayed(delay: f64, delay_moved: bool) -> SubtitleSetup {
    let prefs = crate::playback::subtitle_prefs::SubtitlePreferences {
        delay,
        ..Default::default()
    };
    SubtitleSetup {
        delay_moved,
        ..SubtitleSetup::new(&prefs, crate::playback::subtitle_render::Renderer::Gpui)
    }
}

/// Track 9 is corrected, so going back to it sets the viewer's delay aside.
#[tokio::test]
async fn a_delay_that_steps_aside_leaves_another_tracks_check_running() {
    let deck = Asked::default();
    let mut timings = opened(&deck);
    timings.added(90, file());
    let both = || vec![track(7, Some(70), true), track(9, Some(90), false)];
    timings.tracks(&deck, both());
    timings.check(&deck, 9, finished(Ok(b"fixed".to_vec())));
    land(&mut timings, &deck).await;
    let mut listed = both();
    listed.push(track(10, Some(FIRST_COPY), false));
    timings.tracks(&deck, listed);
    timings.set_up(&deck, &delayed(0.0, false));

    timings.select(&deck, Some(7)).unwrap();
    timings.set_up(&deck, &delayed(-1.5, false));
    timings.check(&deck, 7, finished(Ok(b"fixed".to_vec())));
    timings.select(&deck, Some(9)).unwrap();
    timings.news();
    deck.take();
    timings.set_up(&deck, &delayed(0.0, false));
    assert_eq!(timings.news(), []);
    land(&mut timings, &deck).await;
    assert_eq!(deck.take(), ["add OpenSubtitles ind"], "still under way");
}

#[tokio::test]
async fn moving_the_delay_or_asking_for_another_track_drops_what_is_pending() {
    let deck = Asked::default();
    let mut timings = opened(&deck);
    timings.check(&deck, 7, finished(Ok(b"fixed".to_vec())));
    timings.news();
    timings.set_up(&deck, &delayed(-1.5, true));
    assert_eq!(timings.news(), [(7, None)]);
    land(&mut timings, &deck).await;
    assert_eq!(deck.take(), [""; 0]);

    timings.check(&deck, 7, finished(Ok(b"fixed".to_vec())));
    timings.added(90, file());
    timings.tracks(
        &deck,
        vec![track(7, Some(70), true), track(9, Some(90), false)],
    );
    timings.check(&deck, 9, finished(Err(Timing::Right)));
    land(&mut timings, &deck).await;
    assert_eq!(deck.take(), [""; 0]);
    let news = timings.news();
    assert!(news.contains(&(7, None)), "{news:?}");
    assert_eq!(news.last(), Some(&(9, Some(Timing::Right))));
}

#[tokio::test]
async fn a_copy_mpv_refuses_leaves_the_original_and_is_nobody_elses_failure() {
    let deck = Asked::default();
    let mut timings = opened(&deck);
    timings.check(&deck, 7, finished(Ok(b"fixed".to_vec())));
    land(&mut timings, &deck).await;
    timings.news();
    assert!(!timings.failed(&deck, 70), "an addon's own file");
    assert!(timings.failed(&deck, FIRST_COPY));
    assert_eq!(deck.forgotten.take(), [70, FIRST_COPY]);
    assert_eq!(timings.news(), [(7, Some(Timing::Unfixed(Why::Load)))]);
    // One it doesn't recognise as a subtitle would be refused again.
    for (error, why) in [
        (MpvError::InvalidArgument, Why::Format),
        (MpvError::ShutdownTimeout, Why::Load),
    ] {
        deck.refuses.set(Some(error));
        timings.check(&deck, 7, finished(Ok(b"fixed".to_vec())));
        land(&mut timings, &deck).await;
        assert_eq!(
            timings.news().last(),
            Some(&(7, Some(Timing::Unfixed(why))))
        );
    }
    timings.select(&deck, Some(7)).unwrap();
    assert_eq!(deck.take().last().unwrap(), "select Some(7)");
}

struct Serves(Vec<u8>);

impl MediaFetch for Serves {
    fn fetch(
        &self,
        source: MediaSource,
        _: FetchRequest,
    ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
        let body = futures::stream::iter([Ok(self.0.clone().into())]).boxed();
        Box::pin(async move {
            Ok(FetchResponse {
                status: 200,
                headers: Default::default(),
                body,
                final_source: source,
            })
        })
    }
}

/// Uneven, repeatable gaps between lines, for about 40 minutes.
fn starts() -> Vec<f64> {
    let mut seed = 7_u64;
    let mut at = 20.0;
    (0..500)
        .map(|_| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            at += 2.0 + (seed >> 33) as f64 / f64::from(u32::MAX >> 1) * 6.0;
            at
        })
        .collect()
}

fn film(language: &str) -> EmbeddedTrack {
    film_with(language, starts())
}

fn film_with(language: &str, starts: Vec<f64>) -> EmbeddedTrack {
    let cues = starts
        .into_iter()
        .map(|at| Cue {
            span: Span {
                start: Micros::from_secs(at).unwrap(),
                end: Micros::from_secs(at + 1.5).unwrap(),
            },
            kind: CueKind::Dialogue,
        })
        .collect();
    EmbeddedTrack {
        number: 3,
        language: Some(language.into()),
        forced: false,
        hearing_impaired: false,
        commentary: false,
        partial: false,
        cues: CueTrack::new(cues).unwrap(),
    }
}

fn srt(late: f64) -> Vec<u8> {
    let stamp = |at: f64| {
        let ms = (at * 1_000.0).round() as u64;
        let (s, ms) = (ms / 1_000, ms % 1_000);
        format!("{:02}:{:02}:{:02},{ms:03}", s / 3_600, s / 60 % 60, s % 60)
    };
    let mut text = String::new();
    for (index, at) in starts().into_iter().enumerate() {
        let (from, to) = (stamp(at + late), stamp(at + late + 1.5));
        text += &format!("{}\n{from} --> {to}\nBaris {index}\n\n", index + 1);
    }
    text.into_bytes()
}

async fn serving(subtitle: Vec<u8>) -> Option<Arc<dyn MediaFetch>> {
    Some(Arc::new(Serves(subtitle)))
}

async fn corrected(
    own: Result<Vec<EmbeddedTrack>, Unreadable>,
    subtitle: Vec<u8>,
) -> Result<Vec<u8>, Timing> {
    let fetch = serving(subtitle);
    let fixed = correct(
        fetch,
        file().into(),
        async { own },
        CancellationToken::new(),
    );
    fixed.await.map(|repaired| repaired.text)
}

#[tokio::test]
async fn a_late_translation_moves_onto_the_films_own_lines() {
    let fixed = corrected(Ok(vec![film("eng")]), srt(2.5)).await.unwrap();
    let first = |bytes: &[u8]| Document::parse(bytes.to_vec()).unwrap().track().cues()[0].span;
    let (was, now) = (first(&srt(0.0)), first(&fixed));
    assert!((now.start.secs() - was.start.secs()).abs() < 0.1);
    assert!(String::from_utf8(fixed).unwrap().contains("Baris 499"));
}

#[tokio::test]
async fn a_track_that_says_nothing_for_sure_gives_way_to_the_next() {
    // Same language, so asked first: the opening half of the film, and then another film.
    let half: Vec<f64> = starts().into_iter().take(250).collect();
    let opening = film_with("ind", half.clone());
    assert_eq!(
        corrected(Ok(vec![opening.clone()]), srt(0.0)).await,
        Err(Timing::Unfixed(Why::TooLittle)),
        "right so far says nothing of the rest"
    );
    assert_eq!(
        corrected(Ok(vec![opening, film("eng")]), srt(0.0)).await,
        Err(Timing::Right)
    );
    let mut gaps: Vec<f64> = starts().windows(2).map(|pair| pair[1] - pair[0]).collect();
    gaps.reverse();
    let other = gaps
        .into_iter()
        .scan(20.0, |at, gap| {
            *at += gap;
            Some(*at)
        })
        .collect();
    for (unsure, why) in [
        (film_with("ind", half), Why::TooLittle),
        (film_with("ind", other), Why::Unsure),
    ] {
        assert_eq!(
            corrected(Ok(vec![unsure.clone()]), srt(2.5)).await,
            Err(Timing::Unfixed(why)),
            "never moved by it alone"
        );
        let fixed = corrected(Ok(vec![unsure, film("eng")]), srt(2.5)).await;
        assert!(fixed.is_ok(), "{fixed:?}");
    }
}

#[tokio::test]
async fn what_mpv_is_handed_opens_as_a_subtitle_however_the_first_line_was_written() {
    let plain = String::from_utf8(srt(2.5)).unwrap();
    let times = plain.lines().nth(1).unwrap();
    let (from, to) = times.split_once(" --> ").unwrap();
    for written in [
        times.to_owned(),
        format!("{times}."),
        format!("{from}  -->  {to}"),
        format!("{from}-->{to}"),
    ] {
        let subtitle = plain.replacen(times, &written, 1);
        let fixed = corrected(Ok(vec![film("eng")]), subtitle.into_bytes()).await;
        let fixed = fixed.unwrap_or_else(|why| panic!("{written}: {why:?}"));
        assert!(panorama_mpv::opens_as_subtitle(&fixed), "{written}");
    }
}

/// The index can take a while when little is buffered; the download doesn't wait for it.
#[tokio::test]
async fn the_subtitle_downloads_while_the_films_own_are_read() {
    let (asked, download) = tokio::sync::oneshot::channel();
    let fetch = async move {
        asked.send(()).unwrap();
        serving(srt(2.5)).await
    };
    let own = async move {
        download.await.unwrap();
        Ok(vec![film("eng")])
    };
    let work = correct(fetch, file().into(), own, CancellationToken::new());
    let fixed = tokio::time::timeout(Duration::from_secs(20), work).await;
    assert!(fixed.unwrap().is_ok());
}

#[tokio::test]
async fn a_subtitle_is_left_alone_for_a_reason_the_viewer_can_act_on() {
    let own = || Ok(vec![film("eng")]);
    let unfixed = |why| Err(Timing::Unfixed(why));
    assert_eq!(corrected(own(), srt(0.0)).await, Err(Timing::Right));
    assert_eq!(
        corrected(Err(Unreadable::NotHeld), srt(2.5)).await,
        unfixed(Why::Unread)
    );
    for none in [Err(Unreadable::Format), Ok(vec![])] {
        assert_eq!(corrected(none, srt(2.5)).await, unfixed(Why::NoReference));
    }
    assert_eq!(
        corrected(own(), b"[Script Info]\n".to_vec()).await,
        unfixed(Why::Format)
    );
    let gone = correct(
        async { None },
        file().into(),
        async { own() },
        CancellationToken::new(),
    );
    assert_eq!(gone.await.map(|repaired| repaired.text), unfixed(Why::Load));
    let stopped = CancellationToken::new();
    stopped.cancel();
    let stopped = correct(serving(srt(2.5)), file().into(), async { own() }, stopped).await;
    assert_eq!(stopped.map(|repaired| repaired.text), unfixed(Why::Unsure));
}

/// Five minutes of silence, which is all mpv needs to have somewhere to show subtitles.
fn silence(dir: &std::path::Path) -> std::path::PathBuf {
    let (rate, seconds) = (8_000_u32, 300_u32);
    let data = rate * seconds;
    let mut wav = Vec::with_capacity(44 + data as usize);
    wav.extend(b"RIFF");
    wav.extend((36 + data).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    for half in [1_u16, 1] {
        wav.extend(half.to_le_bytes());
    }
    for word in [rate, rate] {
        wav.extend(word.to_le_bytes());
    }
    for half in [1_u16, 8] {
        wav.extend(half.to_le_bytes());
    }
    wav.extend(b"data");
    wav.extend(data.to_le_bytes());
    wav.resize(44 + data as usize, 128);
    let path = dir.join("silence.wav");
    std::fs::write(&path, wav).unwrap();
    path
}

/// Real libmpv, playing silence paused while a late subtitle is added, corrected and put back.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn real_mpv_shows_the_corrected_lines_and_then_the_original_again() {
    use std::io::{Read, Write};
    let Some(directory) = std::env::var_os("PANORAMA_LIBMPV_DIR") else {
        eprintln!("SKIPPED: PANORAMA_LIBMPV_DIR is unset");
        return;
    };
    const LATE: f64 = 4.0;
    let host = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/a.srt", host.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in host.incoming().flatten() {
            let _ = stream.read(&mut [0; 4096]);
            let body = srt(LATE);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    let dir = std::env::temp_dir().join(format!("panorama-timing-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let film_path = silence(&dir);

    // Kept loaded, as the app does.
    static LIBRARY: std::sync::OnceLock<panorama_mpv::MpvLibrary> = std::sync::OnceLock::new();
    let library = LIBRARY.get_or_init(|| {
        panorama_mpv::Mpv::load_library(Some(std::path::Path::new(&directory))).unwrap()
    });
    let extra = [("vo", "null"), ("ao", "null"), ("http-proxy", "")]
        .map(|(name, value)| (name.into(), value.into()));
    let mut player = library
        .create(panorama_mpv::PlayerOptions {
            wid: None,
            extra: extra.into(),
        })
        .unwrap();
    let events = player.events().unwrap();
    player.set_pause(true).unwrap();
    // A second into the tenth line, where the late file is still showing an earlier one.
    let lines = starts();
    player
        .load_at(film_path.to_str().unwrap(), Some(lines[9] + 1.0))
        .unwrap();

    let desk = Desk {
        player: &player,
        session: None,
        served: &RefCell::default(),
    };
    let mut timings = Timings::default();
    let mut source = None;
    let mut shown: Option<String> = None;
    let mut last = vec![];
    // Runs the backend's part until `done`, as its 10 ms tick would.
    macro_rules! until {
        ($what:literal, $done:expr) => {{
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            loop {
                timings.poll(&desk);
                for event in events.try_iter() {
                    match event {
                        panorama_mpv::PlayerEvent::TrackList(tracks) => {
                            if !tracks.is_empty() && source.is_none() {
                                // The repair refuses this computer's addresses, so it is told
                                // of another one than mpv.
                                source = Some(player.add_subtitle(&url, "Addon", "ind").unwrap());
                                timings.added(source.unwrap(), file());
                            }
                            last = timings.tracks(&desk, tracks);
                        }
                        panorama_mpv::PlayerEvent::SubText(text) => {
                            shown = text.filter(|text| !text.is_empty());
                        }
                        panorama_mpv::PlayerEvent::Error(error) => panic!("{error:?}"),
                        _ => {}
                    }
                }
                if $done {
                    break;
                }
                assert!(std::time::Instant::now() < deadline, $what);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }};
    }
    until!("the addon's track", last.iter().any(|track| track.external));
    let id = last.iter().find(|track| track.external).unwrap().id;
    timings.select(&desk, Some(id)).unwrap();
    until!(
        "the original selected",
        last.iter().any(|track| track.selected && track.id == id)
    );
    assert_ne!(shown.as_deref(), Some("Baris 9"));

    timings.check(&desk, id, |original| {
        Some(Check::start(serving(srt(LATE)), original, async {
            Ok(vec![film("eng")])
        }))
    });
    until!("the corrected line", shown.as_deref() == Some("Baris 9"));
    until!(
        "the original as selected",
        last.iter().any(|track| track.selected && track.id == id)
    );
    assert_eq!(last.iter().filter(|track| track.external).count(), 1);
    let moved = Timing::Fixed(Change::Moved {
        millis: -4_000,
        speed: false,
    });
    assert_eq!(timings.news().last(), Some(&(id, Some(moved))));

    timings.undo(&desk, id);
    until!(
        "the late lines, and the copy gone",
        shown.as_deref() != Some("Baris 9")
            && last.iter().any(|track| track.selected && track.id == id)
    );
    player.stop().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
