use super::*;
use futures::{StreamExt, future::BoxFuture};
use panorama_core::{
    media::{
        MediaError,
        fetch::{FetchRequest, FetchResponse},
    },
    subtitle_sync::{Cue, CueKind, CueTrack, Micros, Span},
};
use std::cell::{Cell, RefCell};

/// What mpv was asked, and the sources it hands out.
#[derive(Default)]
struct Asked {
    log: RefCell<Vec<String>>,
    added: RefCell<Vec<Vec<u8>>>,
    refuses: Cell<bool>,
}

const FIRST_COPY: u64 = 1_000;

impl Deck for Asked {
    fn select(&self, id: Option<i64>) -> Result<(), MpvError> {
        self.log.borrow_mut().push(format!("select {id:?}"));
        Ok(())
    }
    fn add(&self, text: &[u8], title: &str, lang: &str) -> Result<u64, MpvError> {
        if self.refuses.get() {
            return Err(MpvError::InvalidArgument);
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

fn finished(result: Result<Vec<u8>, Timing>) -> impl FnOnce(SubtitleSource) -> Option<Check> {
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
    assert_eq!(timings.news(), [(7, Some(Timing::Fixed))]);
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

    timings.undo(&deck, 7);
    assert_eq!(deck.take(), ["select Some(7)", "remove 8"]);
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

#[tokio::test]
async fn moving_the_delay_or_asking_for_another_track_drops_what_is_pending() {
    let deck = Asked::default();
    let mut timings = opened(&deck);
    timings.check(&deck, 7, finished(Ok(b"fixed".to_vec())));
    timings.news();
    timings.delay(&deck, 0.0);
    assert_eq!(timings.news(), [], "the same delay again moves nothing");
    timings.delay(&deck, -1.5);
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
    assert!(!timings.failed(70), "an addon's own file");
    assert!(timings.failed(FIRST_COPY));
    assert_eq!(timings.news(), [(7, Some(Timing::Unfixed(Why::Load)))]);
    deck.refuses.set(true);
    timings.check(&deck, 7, finished(Ok(b"fixed".to_vec())));
    land(&mut timings, &deck).await;
    assert_eq!(
        timings.news().last(),
        Some(&(7, Some(Timing::Unfixed(Why::Load))))
    );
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
    let cues = starts()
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

async fn corrected(
    own: Result<Vec<EmbeddedTrack>, Unreadable>,
    subtitle: Vec<u8>,
) -> Result<Vec<u8>, Timing> {
    let fetch = move || Some(Box::new(Serves(subtitle)) as Box<dyn MediaFetch>);
    correct(fetch, file(), async { own }, CancellationToken::new()).await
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
    let gone = correct(|| None, file(), async { own() }, CancellationToken::new());
    assert_eq!(gone.await, unfixed(Why::Load));
    let stopped = CancellationToken::new();
    stopped.cancel();
    let fetch = || Some(Box::new(Serves(srt(2.5))) as Box<dyn MediaFetch>);
    assert_eq!(
        correct(fetch, file(), async { own() }, stopped).await,
        unfixed(Why::Unsure)
    );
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

    let mut timings = Timings::default();
    let mut source = None;
    let mut shown: Option<String> = None;
    let mut last = vec![];
    // Runs the backend's part until `done`, as its 10 ms tick would.
    macro_rules! until {
        ($what:literal, $done:expr) => {{
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            loop {
                timings.poll(&player);
                for event in events.try_iter() {
                    match event {
                        panorama_mpv::PlayerEvent::TrackList(tracks) => {
                            if !tracks.is_empty() && source.is_none() {
                                // The repair refuses this computer's addresses, so it is told
                                // of another one than mpv.
                                source = Some(player.add_subtitle(&url, "Addon", "ind").unwrap());
                                timings.added(source.unwrap(), file());
                            }
                            last = timings.tracks(&player, tracks);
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
    timings.select(&player, Some(id)).unwrap();
    until!(
        "the original selected",
        last.iter().any(|track| track.selected && track.id == id)
    );
    assert_ne!(shown.as_deref(), Some("Baris 9"));

    timings.check(&player, id, |file| {
        let fetch = || Some(Box::new(Serves(srt(LATE))) as Box<dyn MediaFetch>);
        Some(Check::start(fetch, file, async { Ok(vec![film("eng")]) }))
    });
    until!("the corrected line", shown.as_deref() == Some("Baris 9"));
    until!(
        "the original as selected",
        last.iter().any(|track| track.selected && track.id == id)
    );
    assert_eq!(last.iter().filter(|track| track.external).count(), 1);
    assert_eq!(timings.news().last(), Some(&(id, Some(Timing::Fixed))));

    timings.undo(&player, id);
    until!(
        "the late lines, and the copy gone",
        shown.as_deref() != Some("Baris 9")
            && last.iter().any(|track| track.selected && track.id == id)
    );
    player.stop().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
