use super::{
    event::{self, Facts},
    queue::{WAITING, approved},
    *,
};
use crate::playback::{
    model::PlaybackError,
    report::{Kind, Reports, Stage},
};
use sentry::protocol::{Breadcrumb, Envelope, Map, Request, User};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::atomic::{AtomicBool, AtomicU16, Ordering},
};

const SECRETS: [&str; 10] = [
    "https://cdn.synthetic.test/film.mkv?token=SYNTH-TOKEN",
    "SYNTH-TOKEN",
    "synthetic.test",
    "Bearer SYNTH-HEADER",
    "/Users/synthetic-user/Movies/Synthetic Title.mkv",
    "synthetic-user",
    "Synthetic Title",
    "203.0.113.77",
    "2001:db8::77",
    "synthetic@example.test",
];

/// Stands in for Sentry on this computer and keeps exactly what arrives.
#[derive(Clone)]
pub(crate) struct Capture {
    port: u16,
    bodies: Arc<Mutex<Vec<String>>>,
    heads: Arc<Mutex<Vec<String>>>,
    /// Takes requests without answering them.
    hold: Arc<AtomicBool>,
    status: Arc<AtomicU16>,
}

impl Capture {
    pub(crate) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let this = Self {
            port: listener.local_addr().unwrap().port(),
            bodies: Default::default(),
            heads: Default::default(),
            hold: Default::default(),
            status: Arc::new(200.into()),
        };
        let server = this.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let server = server.clone();
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream);
                    let (mut head, mut length) = (String::new(), 0);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) < 3 {
                            break;
                        }
                        if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                            length = value.trim().parse().unwrap();
                        }
                        head.push_str(&line);
                    }
                    let mut body = vec![0; length];
                    if head.is_empty() || reader.read_exact(&mut body).is_err() {
                        return;
                    }
                    server.heads.lock().unwrap().push(head);
                    let body = String::from_utf8(body).unwrap();
                    server.bodies.lock().unwrap().push(body);
                    while server.hold.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    let status = server.status.load(Ordering::Acquire);
                    let _ = write!(
                        reader.get_mut(),
                        "HTTP/1.1 {status} X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                    );
                });
            }
        });
        this
    }

    pub(crate) fn reporting(&self, consent: Consent) -> Reporting {
        let dsn = usable(&format!("http://public@127.0.0.1:{}/7", self.port));
        assert!(dsn.is_some());
        let reporting = Reporting::to(dsn, Handle::current(), Default::default());
        reporting.set(None, consent).unwrap();
        reporting
    }

    pub(crate) fn bodies(&self) -> Vec<String> {
        self.bodies.lock().unwrap().clone()
    }

    /// Each report's contents, once `count` have arrived and no more follow.
    pub(crate) fn reports(&self, count: usize) -> Vec<Value> {
        let until = Instant::now() + Duration::from_secs(5);
        while self.bodies().len() < count && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(100));
        let bodies = self.bodies();
        assert_eq!(bodies.len(), count, "{bodies:#?}");
        bodies
            .iter()
            .map(|body| {
                let lines: Vec<_> = body.lines().collect();
                assert_eq!(lines.len(), 3, "one item: {body}");
                serde_json::from_str(lines[2]).unwrap()
            })
            .collect()
    }
}

pub(crate) const ERRORS: Consent = Consent {
    errors: true,
    performance: false,
};
const BOTH: Consent = Consent {
    errors: true,
    performance: true,
};

fn facts() -> Facts {
    Facts {
        tier: Some("Balanced"),
        synthetic: true,
    }
}

fn failure(cause: &'static str) -> Failure {
    Failure {
        cause,
        ..Failure::sample()
    }
}

fn assert_clean(text: &str) {
    let text = text.to_lowercase();
    for secret in SECRETS {
        assert!(!text.contains(&secret.to_lowercase()), "{secret}\n{text}");
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/users/".into());
    for mark in [
        "://",
        "synth-",
        "bearer",
        ".rs",
        &home.to_lowercase(),
        "/target/",
        "server_name",
        "breadcrumb",
    ] {
        assert!(!text.contains(mark), "{mark}\n{text}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_sent_until_allowed_and_anything_unreadable_is_a_no() {
    let capture = Capture::start();
    let store = Store::open_in_memory().unwrap();
    assert_eq!(Consent::load(&store), Consent::default());
    for bytes in [
        &b"nonsense"[..],
        br#"{"errors":"yes"}"#,
        br#"{"performance":true}"#,
    ] {
        assert!(prefs::save(&store, KEY, bytes));
        assert_eq!(Consent::load(&store), Consent::default());
    }
    let reporting = capture.reporting(Consent::load(&store));
    assert!(reporting.live().link.is_none());
    reporting.failure(failure("decode"));
    reporting.panicked(1, true);
    assert_eq!(reporting.ticket(), None);
    reporting.timing(Ticket(0), Timing::sample());
    capture.reports(0);
    // Without an address the switch can't be turned on at all.
    let nowhere = Reporting::to(None, Handle::current(), Default::default());
    nowhere.set(Some(&store), BOTH).unwrap();
    assert_eq!(nowhere.consent(), Consent::default());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_sent_holds_only_expected_fields() {
    let capture = Capture::start();
    let reporting = capture.reporting(BOTH);
    let payload = SECRETS.join(" ");
    reporting.failure(Failure::sample());
    reporting.failure(Failure::lookup(panorama_core::addons::FailureKind::Timeout).unwrap());
    let epoch = reporting.live().epoch;
    reporting.timing(Ticket(epoch), Timing::sample());
    capture.reports(3);
    // The real hook, with a message that quotes everything it shouldn't.
    watch_panics();
    panic::follow(&reporting);
    assert!(
        std::thread::Builder::new()
            .name(payload.clone())
            .spawn(move || std::panic::panic_any(payload))
            .unwrap()
            .join()
            .is_err()
    );
    let reports = capture.reports(4);
    panic::follow(&Reporting::default());
    for body in capture.bodies() {
        assert_clean(&body);
    }
    for (head, report) in capture.heads.lock().unwrap().iter().zip(&reports) {
        assert!(head.starts_with("POST /api/7/envelope/ "), "{head}");
        assert_eq!(report["release"], RELEASE);
        assert_eq!(report["contexts"]["os"]["name"], event_system());
        for absent in ["user", "request", "breadcrumbs", "extra", "message"] {
            assert!(report.get(absent).is_none(), "{absent}");
        }
    }

    let playback = reports
        .iter()
        .find(|report| report["tags"]["cause"] == "decode")
        .unwrap();
    assert_eq!(
        playback["fingerprint"],
        serde_json::json!(["Playback failure", "first picture", "decode"])
    );
    let lookup = reports
        .iter()
        .find(|report| report["tags"]["cause"] == "timeout")
        .unwrap();
    assert_ne!(lookup["fingerprint"], playback["fingerprint"]);
    let timing = reports
        .iter()
        .find(|report| report["transaction"] == "Playback start")
        .unwrap();
    assert_eq!(timing["spans"].as_array().unwrap().len(), 5);

    let crash = &reports[3];
    assert_eq!(crash["level"], "fatal");
    let exception = &crash["exception"]["values"][0];
    assert_eq!(exception["type"], "panic");
    assert!(exception.get("value").is_none());
    let image = &crash["debug_meta"]["images"][0];
    assert_eq!(crash["debug_meta"]["images"].as_array().unwrap().len(), 1);
    assert!(image["name"].as_str().unwrap().starts_with("panorama"));
    let frames = exception["stacktrace"]["frames"].as_array().unwrap();
    assert!(frames.len() > 3);
    assert!(
        frames
            .iter()
            .all(|frame| frame.as_object().unwrap().len() == 1)
    );
}

fn event_system() -> &'static str {
    if cfg!(windows) { "Windows" } else { "macOS" }
}

#[test]
fn turning_it_off_stays_unsaved_until_a_save_succeeds() {
    let reporting = Reporting(Arc::new(Inner {
        available: true,
        ..Default::default()
    }));
    let off = Consent::default();
    reporting.change(ERRORS, |_| Ok(())).unwrap();
    for _ in 0..3 {
        reporting.change(off, |_| Err(())).unwrap_err();
        assert!(reporting.unsaved(), "the saved choice still allows reports");
        assert_eq!(reporting.consent(), off);
    }
    reporting.change(off, |_| Ok(())).unwrap();
    assert!(!reporting.unsaved());
}

#[test]
fn performance_samples_stay_off_when_turning_them_off_is_tried_again() {
    let reporting = Reporting(Arc::new(Inner {
        available: true,
        ..Default::default()
    }));
    reporting.change(ERRORS, |_| Ok(())).unwrap();
    let both = reporting.performance_toggled();
    assert!(both.errors && both.performance);
    reporting.change(both, |_| Ok(())).unwrap();
    for _ in 0..2 {
        assert_eq!(reporting.performance_toggled(), ERRORS);
        reporting.change(ERRORS, |_| Err(())).unwrap_err();
    }
    reporting.change(ERRORS, |_| Ok(())).unwrap();
    assert_eq!(reporting.performance_toggled(), both);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turning_it_off_discards_what_is_waiting_and_survives_a_restart() {
    let capture = Capture::start();
    let store = Store::open_in_memory().unwrap();
    let reporting = capture.reporting(Consent::default());
    reporting.set(Some(&store), BOTH).unwrap();
    assert_eq!(Consent::load(&store), BOTH);
    capture.hold.store(true, Ordering::Release);
    for cause in ["decode", "network", "unknown", "timeout"] {
        reporting.failure(failure(cause));
    }
    // One is under way and unanswered; the others wait behind it.
    capture.reports(1);
    let before = Ticket(reporting.live().epoch);
    let started = Instant::now();
    reporting.set(Some(&store), Consent::default()).unwrap();
    assert!(started.elapsed() < Duration::from_millis(900), "no drain");
    assert!(reporting.live().link.is_none());
    capture.hold.store(false, Ordering::Release);
    reporting.failure(failure("rate limited"));
    reporting.panicked(2, true);
    capture.reports(1);

    let restarted = capture.reporting(Consent::load(&store));
    restarted.failure(failure("decode"));
    capture.reports(1);

    // Allowed again, a play that began before counts for nothing.
    reporting.set(Some(&store), BOTH).unwrap();
    reporting.timing(before, Timing::sample());
    reporting.failure(failure("decode"));
    let reports = capture.reports(2);
    assert_eq!(reports[1]["tags"]["cause"], "decode");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timing_needs_its_own_consent_and_ends_with_either() {
    let capture = Capture::start();
    let reporting = capture.reporting(ERRORS);
    assert!((0..500).all(|_| reporting.ticket().is_none()));
    reporting.set(None, BOTH).unwrap();
    let drawn = (0..4000).filter(|_| reporting.ticket().is_some()).count();
    assert!((100..320).contains(&drawn), "about 5%: {drawn}");
    let ticket = Ticket(reporting.live().epoch);
    reporting.set(None, ERRORS).unwrap();
    reporting.timing(ticket, Timing::sample());
    capture.reports(0);
    reporting.set(None, BOTH).unwrap();
    reporting.set(None, Consent::default()).unwrap();
    // Turning reports back on doesn't bring timing with it.
    reporting.set(None, ERRORS).unwrap();
    assert_eq!(reporting.consent(), ERRORS);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_outage_neither_floods_nor_grows() {
    let capture = Capture::start();
    let reporting = capture.reporting(ERRORS);
    for _ in 0..1000 {
        reporting.failure(failure("network"));
    }
    capture.reports(1);
    // Different failures beyond what may wait are dropped without blocking.
    capture.hold.store(true, Ordering::Release);
    let started = Instant::now();
    for kind in 0..200 {
        reporting.send(1000 + kind, |facts, repeats| {
            failure("decode").event(facts, repeats)
        });
    }
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(reporting.live().seen.len() <= KINDS);
    // A crash doesn't wait behind them.
    let live = reporting.live();
    live.link
        .as_ref()
        .unwrap()
        .client
        .capture_event(event::panic(event::frames(), &facts(), 0), None);
    drop(live);
    std::thread::sleep(Duration::from_millis(300));
    assert!(capture.bodies().iter().any(|b| b.contains("fatal")));
    capture.hold.store(false, Ordering::Release);
    std::thread::sleep(Duration::from_millis(500));
    assert!(capture.bodies().len() <= WAITING + 3);
}

#[test]
fn a_repeat_is_counted_and_sent_with_the_next_report() {
    let mut live = Live::default();
    let now = Instant::now();
    assert_eq!(live.admit(1, now), Some(0));
    assert_eq!(live.admit(1, now), None);
    assert_eq!(live.admit(1, now), None);
    assert_eq!(live.admit(2, now), Some(0), "another failure is its own");
    assert_eq!(live.admit(1, now + REPEAT_AFTER), Some(2));
    for kind in 10..200 {
        live.admit(kind, now);
    }
    assert_eq!(live.sent, MAX_REPORTS);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rate_limit_pauses_sending() {
    let capture = Capture::start();
    let reporting = capture.reporting(ERRORS);
    capture.status.store(429, Ordering::Release);
    reporting.failure(failure("decode"));
    capture.reports(1);
    reporting.failure(failure("network"));
    capture.reports(1);
    let started = Instant::now();
    reporting.set(None, Consent::default()).unwrap();
    assert!(started.elapsed() < Duration::from_millis(900));
}

#[test]
fn a_report_with_anything_unexpected_is_refused() {
    type Change = fn(&mut Event<'static>);
    let good = || Failure::sample().event(&facts(), 3);
    assert!(approved(&good().into()).is_some());
    assert!(approved(&event::panic(event::frames(), &facts(), 0).into()).is_some());
    assert!(approved(&Timing::sample().transaction(&facts()).into()).is_some());
    let changes: [Change; 10] = [
        |e| e.message = Some("text".into()),
        |e| e.server_name = Some("computer".into()),
        |e| {
            e.user = Some(User {
                id: Some("1".into()),
                ..Default::default()
            });
        },
        |e| e.request = Some(Request::default()),
        |e| e.breadcrumbs.values.push(Breadcrumb::default()),
        |e| {
            e.extra.insert("title".into(), "x".into());
        },
        |e| {
            e.tags.insert("title".into(), "x".into());
        },
        |e| {
            e.tags.insert("cause".into(), SECRETS[0].into());
        },
        |e| {
            e.tags.insert("cause".into(), SECRETS[9].into());
        },
        |e| e.modules = Map::from([("a".into(), "1".into())]),
    ];
    for (index, change) in changes.into_iter().enumerate() {
        let mut event = good();
        change(&mut event);
        assert!(approved(&event.into()).is_none(), "change {index}");
    }
    let mut two: Envelope = good().into();
    two.add_item(Timing::sample().transaction(&facts()));
    assert!(approved(&two).is_none());
}

#[test]
fn the_sample_shows_every_part_of_a_report() {
    let mut event = Failure::sample().event(&facts(), 0);
    event.release = Some(RELEASE.into());
    let shown = event::describe(&event);
    for value in event.tags.values() {
        assert!(
            shown
                .iter()
                .any(|(_, text)| text.eq_ignore_ascii_case(value)),
            "{value}"
        );
    }
    assert!(shown.iter().any(|(label, _)| *label == "System"));
    assert!(
        shown
            .iter()
            .any(|(_, text)| text == env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn only_https_or_this_computer_is_a_destination() {
    for dsn in ["", "nonsense", "http://public@example.test/1"] {
        assert!(usable(dsn).is_none(), "{dsn}");
    }
    assert!(usable(" https://public@example.test/1\n").is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_play_is_reported_once_and_only_when_it_is_out_of_options() {
    let capture = Capture::start();
    let reporting = capture.reporting(ERRORS);
    let reports = Reports::new(reporting);
    let first = reports.begin(Kind::Film, false);
    first.failed(PlaybackError::SourceExpired);
    let second = reports.begin(Kind::Film, true);
    second.preview(Stage::Opened, 300);
    second.exhausted(PlaybackError::Decode);
    second.exhausted(PlaybackError::Decode);
    second.stuck();
    for quiet in [
        PlaybackError::NoSource,
        PlaybackError::ChooseCopy,
        PlaybackError::Account,
        PlaybackError::NoPeers,
    ] {
        reports.begin(Kind::Film, false).exhausted(quiet);
    }
    reports.begin(Kind::Test, false).stuck();
    let sent: Vec<_> = capture
        .reports(2)
        .into_iter()
        .map(|report| report["tags"].clone())
        .collect();
    assert_eq!(sent[0]["stage"], "first picture");
    assert_eq!(sent[0]["cause"], "decode");
    assert_eq!(sent[1]["cause"], "no picture");
    assert_eq!(sent[1]["test_clip"], "yes");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_timed_play_sends_how_it_started_and_never_how_long_it_ran() {
    let capture = Capture::start();
    let reports = Reports::new(capture.reporting(BOTH));
    // One play in twenty is timed; keep starting them until one is.
    let until = Instant::now() + Duration::from_secs(10);
    let record = loop {
        assert!(Instant::now() < until);
        let record = reports.begin(Kind::Film, false);
        if record.timed() {
            break record;
        }
    };
    record.preview(Stage::Resolved, 200);
    record.preview(Stage::Opened, 500);
    capture.reports(0);
    record.preview(Stage::Restarted, 700);
    // Closing it later adds nothing.
    record.stopped();
    let sent = capture.reports(1).remove(0);
    let steps: Vec<_> = sent["spans"]
        .as_array()
        .unwrap()
        .iter()
        .map(|span| span["op"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(steps, ["source.resolve", "media.open", "picture.first"]);
    assert_eq!(sent["contexts"]["trace"]["status"], "ok");
}
