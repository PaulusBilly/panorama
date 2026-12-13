use super::{super::selection::SourceRef, *};
use crate::performance::{Current, Device, Gpu, Renderer};
use panorama_mpv::{CacheState, MpvError, Track, TrackKind};

/// Every kind of text the report must never carry. All made up.
pub(in crate::playback) const SECRETS: [&str; 12] = [
    "https://cdn.synthetic.test/film.mkv?token=SYNTH-TOKEN",
    "SYNTH-TOKEN",
    "synthetic.test",
    "Bearer SYNTH-HEADER",
    "SYNTH-HEADER",
    "/Users/synthetic-user/Movies/Synthetic Title.mkv",
    "synthetic-user",
    "Synthetic Title",
    "203.0.113.77",
    "2001:db8::77",
    "0123456789abcdef0123456789abcdef01234567",
    "synthetic@example.test",
];

pub(in crate::playback) fn assert_clean(text: &str) {
    let text = text.to_lowercase();
    for secret in SECRETS {
        assert!(!text.contains(&secret.to_lowercase()), "{secret}\n{text}");
    }
    for mark in ["://", "token", "bearer", "/users/", "synth"] {
        assert!(!text.contains(mark), "{mark}\n{text}");
    }
}

fn everything() -> String {
    SECRETS.join(" ")
}

fn rows<'a>(report: &'a Report, title: &str) -> &'a [(&'static str, String)] {
    let section = report.sections.iter().find(|s| s.title == title);
    &section.unwrap_or_else(|| panic!("no section {title}")).rows
}

fn value(report: &Report, title: &str, label: &str) -> String {
    let rows = rows(report, title);
    let row = rows.iter().find(|(name, _)| *name == label);
    row.unwrap_or_else(|| panic!("no row {label}")).1.clone()
}

fn model() -> PlaybackModel {
    let mut model = PlaybackModel::new(everything(), SourceRef::default());
    model.apply(HostEvent::Resolving);
    model
}

fn play(record: &Recorder, model: &mut PlaybackModel, events: Vec<HostEvent>) {
    for event in events {
        model.apply(event.clone());
        record.observe(&event, model);
    }
}

fn track(kind: TrackKind, codec: &str) -> Track {
    Track {
        id: 1,
        kind,
        title: Some(everything()),
        lang: Some(everything()),
        codec: Some(codec.into()),
        default: false,
        forced: false,
        external: false,
        source: Some(0x5717_4e7c),
        hearing_impaired: false,
        selected: true,
    }
}

#[test]
fn nothing_from_outside_reaches_the_report() {
    let reports = Reports::default();
    let record = reports.begin(Kind::Film, false);
    record.transport(Transport::Proxy {
        transfer: HttpTransfer::Chunked,
        reason: "selected",
    });
    record.proxy(&MediaProxyEvent::Probe {
        result: ProbeResult::Failed,
        status: Some(403),
        ms: 1,
        error: Some(panorama_core::media::MediaError::Representation(
            "SYNTH-TOKEN",
        )),
    });
    let mut model = model();
    play(
        &record,
        &mut model,
        vec![
            HostEvent::Loading,
            HostEvent::Mpv(PlayerEvent::TrackList(vec![
                track(TrackKind::Video, &everything()),
                track(TrackKind::Audio, "aac"),
            ])),
            HostEvent::Mpv(PlayerEvent::HwdecCurrent(Some(everything()))),
            HostEvent::Mpv(PlayerEvent::VideoOutput(Some(everything()))),
            HostEvent::Mpv(PlayerEvent::SubText(Some(everything()))),
            HostEvent::Mpv(PlayerEvent::Error(MpvError::Loading)),
        ],
    );
    let performance = Current::default();
    let mut view = performance.view();
    view.device = Device {
        gpu: Some(Gpu {
            name: format!("NVIDIA {}", everything()),
            driver: Some(everything()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let report = reports.report(Some(&Machine::new(&view, Memory::default())));
    let text = report.text();
    assert_clean(&text);
    assert!(text.contains("Graphics: NVIDIA\n"), "{text}");
    assert!(text.contains("Graphics driver: Not measured\n"), "{text}");
    assert_eq!(value(&report, "Play 1", "Renderer"), "Other");
    assert_eq!(value(&report, "Play 1", "Decoder"), "Hardware");
    assert_eq!(
        value(&report, "Play 1", "Source answered"),
        "Failed with status 403"
    );
    // The copied text is the shown rows and a heading, nothing more.
    let shown: usize = report.sections.iter().map(|s| s.rows.len() + 2).sum();
    assert_eq!(text.lines().count(), shown + 1);
}

#[test]
fn what_was_not_measured_never_reads_as_zero() {
    let reports = Reports::default();
    let record = reports.begin(Kind::Film, false);
    let report = reports.report(None);
    for label in [
        "Source lookup",
        "Transport",
        "Connection opened",
        "Source answered",
        "First media byte",
        "Playback restarted",
        "First frame on screen",
        "Retries",
        "Download",
        "Buffer",
        "Decoder",
        "Renderer",
    ] {
        assert_eq!(value(&report, "Play 1", label), "Not measured", "{label}");
    }
    assert_eq!(
        value(&report, "Play 1", "Dropped frames"),
        "not reported late · not reported skipped"
    );
    record.transport(Transport::Proxy {
        transfer: HttpTransfer::Adaptive,
        reason: "not_ranged",
    });
    let mut model = model();
    play(
        &record,
        &mut model,
        vec![HostEvent::Mpv(PlayerEvent::FramesDropped(DroppedFrames {
            output: Some(0),
            decoder: None,
        }))],
    );
    let report = reports.report(None);
    assert_eq!(value(&report, "Play 1", "Retries"), "0");
    assert_eq!(
        value(&report, "Play 1", "Dropped frames"),
        "0 late · not reported skipped"
    );
    assert_eq!(
        value(&report, "Play 1", "Transport"),
        "Local proxy, Efficiency (no byte ranges)"
    );
}

#[test]
fn a_restart_is_inferred_and_never_claims_a_frame_on_screen() {
    let reports = Reports::default();
    let record = reports.begin(Kind::Test, false);
    record.transport(Transport::File);
    let setup = Setup {
        renderer: Renderer::GpuNext,
        hardware: true,
    };
    record.started(setup, false, 64 << 20);
    let report = reports.report(None);
    let title = "Play 1 (test clip)";
    assert_eq!(
        value(&report, title, "Renderer"),
        "GPU Next requested, not confirmed"
    );
    let mut model = model();
    let cache = |seconds| {
        HostEvent::Mpv(PlayerEvent::DemuxerCacheState(CacheState {
            buffered_seconds: Some(seconds),
            ..Default::default()
        }))
    };
    play(
        &record,
        &mut model,
        vec![
            HostEvent::Loading,
            HostEvent::Mpv(PlayerEvent::TimePos(Some(0.0))),
            HostEvent::Mpv(PlayerEvent::PlaybackRestart),
            HostEvent::Mpv(PlayerEvent::HwdecCurrent(Some("videotoolbox".into()))),
            HostEvent::Mpv(PlayerEvent::VideoOutput(Some("gpu-next".into()))),
            cache(0.0),
            HostEvent::Mpv(PlayerEvent::TimePos(Some(1.0))),
            cache(4.0),
            cache(2.5),
            cache(5.0),
            HostEvent::Mpv(PlayerEvent::EofReached(true)),
        ],
    );
    let report = reports.report(None);
    assert!(value(&report, title, "Playback restarted").ends_with("first picture inferred"));
    assert_eq!(
        value(&report, title, "First frame on screen"),
        "Not measured"
    );
    assert_eq!(value(&report, title, "Renderer"), "GPU Next");
    assert_eq!(value(&report, title, "Decoder"), "VideoToolbox");
    assert_eq!(value(&report, title, "Buffer"), "5.0 s last · 2.5 s lowest");
    assert_eq!(value(&report, title, "Result"), "Reached the end");
    // A clip has no source to look up or download.
    let labels: Vec<_> = rows(&report, title).iter().map(|(name, _)| *name).collect();
    assert!(!labels.contains(&"Source lookup") && !labels.contains(&"Download"));
}

#[test]
fn old_plays_make_room_and_late_news_stays_with_its_own_play() {
    let reports = Reports::default();
    let first = reports.begin(Kind::Film, false);
    for _ in 0..KEPT {
        reports.begin(Kind::Film, true);
    }
    // Gone, so this changes nothing.
    first.failed(PlaybackError::Decode);
    let report = reports.report(None);
    assert_eq!(report.sections.len(), KEPT);
    assert_eq!(report.sections[0].title, format!("Play {}", KEPT + 1));
    assert!(!report.text().contains("Couldn’t decode"));

    let older = reports.begin(Kind::Film, false);
    let newer = reports.begin(Kind::Film, true);
    older.transport(Transport::Torrent);
    older.stopped();
    let report = reports.report(None);
    assert_eq!(value(&report, "Play 7", "Transport"), "Torrent");
    assert_eq!(value(&report, "Play 8", "Transport"), "Not measured");
    // A play that failed keeps its failure when it is closed, and takes no more events.
    newer.failed(PlaybackError::RateLimited);
    newer.stopped();
    reports.current().transport(Transport::File);
    let report = reports.report(None);
    assert_eq!(value(&report, "Play 8", "Result"), "Rate limited");
    assert_eq!(
        value(&report, "Play 8", "Next step"),
        PlaybackError::RateLimited.message()
    );
    assert_eq!(value(&report, "Play 8", "Transport"), "Not measured");
}

#[test]
fn each_addon_answers_for_itself_without_a_name() {
    let reports = Reports::default();
    let mut lookup = Lookup {
        started: Instant::now(),
        first_answer: Some(Duration::from_millis(40)),
        first_playable: None,
        finished: None,
        failure: None,
        nobody_asked: false,
        answers: vec![Answer::Failed(FailureKind::InvalidResponse)],
        more: 0,
    };
    reports.lookup(Some(lookup.clone()));
    reports.begin(Kind::Film, false);
    let report = reports.report(None);
    assert_eq!(
        value(&report, "Play 1", "Source lookup"),
        "Addons still answering"
    );
    assert_eq!(
        value(&report, "Play 1", "First playable source"),
        "Not measured"
    );
    // Later answers to the same lookup reach the play already running.
    lookup.finished = Some(Duration::from_millis(900));
    lookup.answers.extend([
        Answer::Empty,
        Answer::Sources {
            found: 4,
            playable: 3,
        },
    ]);
    reports.lookup(Some(lookup));
    let text = reports.report(None).text();
    assert!(text.contains("Finished in 900 ms"));
    assert!(text.contains("Addon: 1: Unreadable answer."), "{text}");
    assert!(text.contains("Addon: 2: Answered with no sources"));
    assert!(text.contains("Addon: 3: 4 sources, 3 playable"));
    // The next film starts without it.
    reports.lookup(None);
    reports.begin(Kind::Film, false);
    let report = reports.report(None);
    assert_eq!(value(&report, "Play 2", "Source lookup"), "Not measured");
}

#[test]
fn a_party_reports_paths_and_drift_only_for_a_film() {
    let reports = Reports::default();
    let guest = Party {
        drift: Some(-0.084),
        ..Party::new(false, [Some(PathKind::Relayed)])
    };
    reports.begin(Kind::Test, false);
    reports.party(guest);
    assert!(!reports.report(None).text().contains("Party"));
    reports.begin(Kind::Film, false);
    reports.party(guest);
    let report = reports.report(None);
    assert_eq!(value(&report, "Play 2", "Party drift"), "-84 ms");
    assert_eq!(
        value(&report, "Play 2", "Party connection"),
        "0 direct · 1 relayed · 0 unsettled"
    );
    let host = Party::new(true, [Some(PathKind::Direct), None]);
    reports.party(host);
    let report = reports.report(None);
    assert_eq!(
        value(&report, "Play 2", "Party connection"),
        "1 direct · 0 relayed · 1 unsettled"
    );
}
