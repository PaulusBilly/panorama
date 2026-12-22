use super::*;

fn fake() -> (Player, Receiver<Request>, Sender<Result<(), MpvError>>) {
    let (commands, incoming) = mpsc::channel();
    let (updates, events) = mpsc::channel();
    let (completed, done) = mpsc::channel();
    (
        Player {
            commands,
            events: Some(events),
            updates,
            done: Some(done),
            stopping: Arc::new(AtomicBool::new(false)),
            wake: Arc::new(Wake::default()),
            terminal: Arc::new(AtomicBool::new(false)),
        },
        incoming,
        completed,
    )
}

#[test]
fn close_is_nonblocking_delivers_shutdown_once_and_disconnects() {
    let (mut player, incoming, completed) = fake();
    let events = player.events().unwrap();
    assert_eq!(player.events().unwrap_err(), MpvError::EventsTaken);
    player
        .load("https://private.invalid/x?token=secret")
        .unwrap();
    assert!(matches!(incoming.recv().unwrap(), Request::Command(_)));
    let close = player.close();
    completed.send(Ok(())).unwrap();
    assert_eq!(close.recv_timeout(Duration::from_secs(1)).unwrap(), Ok(()));
    assert_eq!(
        events.recv_timeout(Duration::from_secs(1)).unwrap(),
        PlayerEvent::Shutdown
    );
    assert!(events.recv_timeout(Duration::from_secs(1)).is_err());
    assert!(incoming.recv_timeout(Duration::from_secs(1)).is_err());
}

#[test]
fn scalars_and_convenience_arguments_are_validated() {
    let (player, _, completed) = fake();
    assert_eq!(player.set_volume(f64::NAN), Err(MpvError::InvalidArgument));
    assert_eq!(
        player.seek(-1.0, SeekMode::Absolute),
        Err(MpvError::InvalidArgument)
    );
    assert_eq!(
        player.set_audio_track(Some(0)),
        Err(MpvError::InvalidArgument)
    );
    assert_eq!(player.command(&[]), Err(MpvError::InvalidArgument));
    assert_eq!(player.load("secret\0url"), Err(MpvError::InvalidArgument));
    assert_eq!(
        player.property("speed", f64::INFINITY),
        Err(MpvError::InvalidArgument)
    );
    completed.send(Ok(())).unwrap();
}

#[test]
fn shutdown_notification_is_idempotent() {
    let (send, recv) = mpsc::channel();
    let terminal = AtomicBool::new(false);
    shutdown_event(&send, &terminal);
    shutdown_event(&send, &terminal);
    assert_eq!(
        recv.try_iter().collect::<Vec<_>>(),
        vec![PlayerEvent::Shutdown]
    );
}

#[test]
fn timeout_does_not_claim_actual_shutdown() {
    let (mut player, _incoming, completed) = fake();
    let events = player.events().unwrap();
    let result = player.begin_close_with_timeout(Duration::from_millis(10));
    assert_eq!(
        result.recv_timeout(Duration::from_secs(1)).unwrap(),
        Err(MpvError::ShutdownTimeout)
    );
    assert_eq!(
        events.recv_timeout(Duration::from_secs(1)).unwrap(),
        PlayerEvent::Error(MpvError::ShutdownTimeout)
    );
    assert!(!player.terminal.load(Ordering::Acquire));
    assert!(events.try_recv().is_err());
    shutdown_event(&player.updates, &player.terminal);
    assert_eq!(events.try_recv().unwrap(), PlayerEvent::Shutdown);
    drop(completed);
}

#[test]
fn drop_uses_the_same_nonblocking_shutdown_path() {
    let (mut player, _incoming, completed) = fake();
    let events = player.events().unwrap();
    completed.send(Ok(())).unwrap();
    drop(player);
    assert_eq!(
        events.recv_timeout(Duration::from_secs(1)).unwrap(),
        PlayerEvent::Shutdown
    );
}

#[test]
fn set_property_accepts_only_listed_names() {
    let (player, incoming, _completed) = fake();
    for name in ["wid", "options/wid", "include", "profile"] {
        assert_eq!(
            player.set_property(name, "1"),
            Err(MpvError::InvalidArgument),
            "{name}"
        );
    }
    assert!(incoming.try_recv().is_err());
    player.set_property("mute", true).unwrap();
    assert!(matches!(incoming.try_recv(), Ok(Request::Property(name, _)) if name == "mute"));
}

#[test]
fn speed_is_accepted_as_a_float() {
    let (player, incoming, _completed) = fake();
    player.set_property("speed", 1.05_f64).unwrap();
    assert!(matches!(incoming.try_recv(), Ok(Request::Property(name, _)) if name == "speed"));
}

#[test]
fn subtitles_are_added_only_from_web_urls_and_not_selected() {
    let (player, incoming, completed) = fake();
    for url in [
        "file:///etc/passwd",
        "edl://x",
        "/tmp/a.srt",
        "av://lavfi:x",
    ] {
        assert_eq!(
            player.add_subtitle(url, "Addon", "eng"),
            Err(MpvError::InvalidArgument),
            "{url}"
        );
    }
    player
        .add_subtitle("https://subs.invalid/a.srt", "OpenSubtitles", "eng")
        .unwrap();
    // Its own request, so a failed download is the subtitle's, not playback's.
    let Request::Subtitle(args) = incoming.recv().unwrap() else {
        panic!("expected a subtitle request");
    };
    assert_eq!(
        args,
        [
            "sub-add",
            "https://subs.invalid/a.srt",
            "auto",
            "OpenSubtitles",
            "eng"
        ]
    );
    completed.send(Ok(())).unwrap();
}

#[test]
fn a_resume_opens_the_file_at_its_position_in_one_command() {
    let (player, incoming, completed) = fake();
    player
        .load_at("https://media.invalid/a.mkv", Some(1234.5))
        .unwrap();
    let Request::Command(args) = incoming.recv().unwrap() else {
        panic!("expected a command");
    };
    assert_eq!(
        args,
        [
            "loadfile",
            "https://media.invalid/a.mkv",
            "replace",
            "-1",
            "start=1234.5"
        ]
    );
    completed.send(Ok(())).unwrap();
    // No position, or one that is not a real time, opens from the start.
    for start in [None, Some(-1.0), Some(f64::NAN)] {
        player
            .load_at("https://media.invalid/a.mkv", start)
            .unwrap();
        let Request::Command(args) = incoming.recv().unwrap() else {
            panic!("expected a command");
        };
        assert_eq!(args, ["loadfile", "https://media.invalid/a.mkv", "replace"]);
        completed.send(Ok(())).unwrap();
    }
}

#[test]
fn direct_open_retries_keep_the_resume_position_and_stop_after_three() {
    let mut open = OpenRetry::default();
    let args = [
        "loadfile",
        "https://media.invalid/a",
        "replace",
        "-1",
        "start=125",
    ]
    .map(String::from);
    open.command(&args);
    let mut now = Instant::now();
    let failed = crate::EndReason::Error(MpvError::Loading);
    for delay in [0, 1, 3] {
        assert!(open.retry(failed, now));
        if delay > 0 {
            assert!(open.ready(now).is_none());
        }
        now += Duration::from_secs(delay);
        assert_eq!(open.ready(now), Some(args.as_slice()));
        assert!(open.ready(now).is_none());
    }
    assert!(!open.retry(failed, now));
}

#[test]
fn a_stop_or_replacement_cancels_backoff_and_local_files_never_retry() {
    let now = Instant::now();
    let failed = crate::EndReason::Error(MpvError::Loading);
    let mut open = OpenRetry::default();
    for command in [
        vec!["stop".into()],
        vec!["loadfile".into(), "movie.mkv".into()],
    ] {
        open.command(&["loadfile".into(), "http://media.invalid/a".into()]);
        assert!(open.retry(failed, now));
        open.command(&command);
        assert!(open.ready(now).is_none());
        assert!(!open.retry(failed, now));
    }
    open.command(&["loadfile".into(), "https://media.invalid/a".into()]);
    assert!(!open.retry(crate::EndReason::Error(MpvError::Demuxer), now));
}
