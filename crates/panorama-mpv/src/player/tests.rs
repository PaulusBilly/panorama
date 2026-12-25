use super::*;

fn fake() -> (Player, Receiver<Request>, Sender<Result<(), MpvError>>) {
    let (commands, incoming) = mpsc::channel();
    let (updates, events) = mpsc::channel();
    let (completed, done) = mpsc::channel();
    (
        Player {
            commands,
            events: Some(events),
            updates: updates.into(),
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
    for volume in [f64::NAN, -1.0, 100.1, 150.0] {
        assert_eq!(player.set_volume(volume), Err(MpvError::InvalidArgument));
    }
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
    let send = Updates::from(send);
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
    player.set_volume(100.0).unwrap();
    assert!(matches!(incoming.try_recv(), Ok(Request::Property(name, _)) if name == "volume"));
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
    let Request::Subtitle { args, .. } = incoming.recv().unwrap() else {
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
fn a_subtitle_from_memory_can_only_name_its_own_bytes() {
    let (player, incoming, completed) = fake();
    let first = player
        .add_subtitle_text(b"WEBVTT\n/a\xff", "Addon", "eng")
        .unwrap();
    let second = player
        .add_subtitle_text(b"WEBVTT\n/b", "Addon", "eng")
        .unwrap();
    assert_ne!(first, second);
    let Request::Subtitle { source, args } = incoming.recv().unwrap() else {
        panic!("expected a subtitle request");
    };
    assert_eq!(source, first);
    assert_eq!(args[1], "hex://5745425654540a2f61ff");
    completed.send(Ok(())).unwrap();
}

#[test]
fn only_a_subtitle_is_loaded_from_memory() {
    const CUE: &str = "1\n00:00:01,000 --> 00:00:02,000\nHi\n";
    let (player, _incoming, _completed) = fake();
    let add = |text: &[u8]| player.add_subtitle_text(text, "Addon", "eng");
    for taken in [
        CUE.to_owned(),
        format!("\u{feff}\r\n{}", CUE.replace('\n', "\r\n")),
        "WEBVTT - title\n\n00:01.000 --> 00:02.000\nHi\n".to_owned(),
        // What FFmpeg reads past: a stray character, wide spacing, odd decimals, settings.
        CUE.replace("02,000", "02,000."),
        CUE.replace(
            "02,000",
            "02,000, X1:10 X2:20 Y1:30 Y2:40 and more than is ever looked at",
        ),
        CUE.replace(" --> ", "   -->  "),
        CUE.replace("01,000", "1.5").replace("02,000", "02,0001"),
        CUE.replacen("1\n", " 1 first\n", 1),
        CUE.replace("00:00:01,000", "00: 00: 01, 000")
            .replace("00:00:02,000", "00:00:62,000"),
        format!("{}{CUE}", "\n".repeat(900)),
    ] {
        assert!(add(taken.as_bytes()).is_ok(), "{taken:?}");
    }
    // Each of these holds a real cue further down, which is all a subtitle parser looks for.
    for head in [
        "# mpv EDL v0\n/etc/hosts\n",
        "\u{feff}#EXTM3U\nhttp://192.168.1.1/\n",
        "ffconcat version 1.0\nfile /etc/hosts\n",
        "[playlist]\nFile1=/etc/hosts\n",
        "FILE \"/etc/hosts\" WAVE\n",
        "<MPD>\n",
        "WEBVTTX\n",
        "1\nc=IN IP4 192.168.1.1\n",
        "WEBVTT\u{c}\nc=IN IP4 192.168.1.1\n",
        "1\n1 --> \nc=IN IP4 192.168.1.1\n",
        // FFmpeg wants the spaces around the first arrow, and nothing before its time.
        "1\n00:00:01,000-->00:00:02,000\nc=IN IP4 192.168.1.1\n",
        "1\nx00:00:01,000 --> 00:00:02,000\nc=IN IP4 192.168.1.1\n",
        "one\n00:00:01,000 --> 00:00:02,000\nc=IN IP4 192.168.1.1\n",
        "1\n00:00:01,000 --> soon\nc=IN IP4 192.168.1.1\n",
        "1\n\n00:00:01,000 --> 00:00:02,000\nc=IN IP4 192.168.1.1\n",
        "1111111111111111111111111111111111111111111111111111111111111111\n",
    ] {
        let text = format!("{head}{CUE}");
        assert_eq!(
            add(text.as_bytes()),
            Err(MpvError::InvalidArgument),
            "{head:?}"
        );
    }
    // A cue so far down that mpv, which looks at the start first, could try other formats.
    for blank in ["\n", "\r\n"] {
        let text = format!("{}{CUE}", blank.repeat(1_100));
        assert_eq!(add(text.as_bytes()), Err(MpvError::InvalidArgument));
    }
    assert_eq!(add(b""), Err(MpvError::InvalidArgument));
    let long = CUE.repeat(MAX_SUBTITLE_TEXT / CUE.len() + 1);
    assert_eq!(add(long.as_bytes()), Err(MpvError::InvalidArgument));
}

#[test]
fn a_subtitle_added_by_url_has_the_source_that_url_names() {
    let (player, _incoming, _completed) = fake();
    let url = "https://subs.invalid/a.srt?token=secret";
    let source = player.add_subtitle(url, "Addon", "eng").unwrap();
    assert_eq!(source, crate::subtitle_source(url));
}

#[test]
fn a_film_is_folded_only_where_the_output_takes_fewer_channels() {
    let start = Instant::now();
    let later = start + SETTLE;
    let mut chain = Chain::default();
    chain.heard(Some(6), Some(6), start);
    assert!(!chain.settle(start), "the output is still opening");
    assert!(chain.settle(later) && chain.fold.is_none());
    assert!(!chain.settle(later), "nothing changed since");

    chain.heard(Some(6), Some(2), start);
    assert!(chain.settle(later) && chain.fold == Some(2));
    // Folded, the output reports two whatever it could take. Another device is asked again.
    chain.output_set("audio-device", "hdmi", start);
    assert_eq!(chain.fold, None);
    chain.heard(Some(6), Some(6), start);
    assert!(chain.settle(later) && chain.fold.is_none());
    chain.output_set("audio-device", "hdmi", later);
    assert!(!chain.settle(later + SETTLE), "the same device again");

    // Stereo asked for needs no answer from the output.
    chain.output_set("audio-channels", "stereo", start);
    assert_eq!(chain.fold, Some(2));
    // A stereo film has nothing to fold.
    chain.heard(Some(2), Some(2), start);
    assert!(chain.settle(later) && chain.fold.is_none());
}

#[test]
fn a_film_is_folded_into_as_many_channels_as_the_output_takes() {
    let start = Instant::now();
    let later = start + SETTLE;
    for (source, output, fold) in [
        (8, 6, Some(6)),
        (8, 2, Some(2)),
        (6, 1, Some(1)),
        (2, 1, Some(1)),
        (8, 8, None),
        (6, 8, None),
        (1, 2, None),
        (6, 0, None),
    ] {
        let mut chain = Chain::default();
        chain.heard(Some(source), Some(output), start);
        assert!(chain.settle(later));
        assert_eq!(chain.fold, fold, "{source} into {output}");
        // The output now reports what it is given, which is no news.
        chain.heard(Some(source), fold.or(Some(output)), later);
        chain.settle(later + SETTLE);
        assert_eq!(chain.fold, fold, "{source} into {output}, still");
    }

    // 5.1 asked for folds 7.1 at once, and further where the device has only two.
    let mut chain = Chain::default();
    chain.heard(Some(8), Some(8), start);
    chain.settle(later);
    chain.output_set("audio-channels", "5.1", start);
    assert_eq!(chain.fold, Some(6));
    chain.heard(Some(8), Some(2), start);
    assert!(chain.settle(later));
    assert_eq!(chain.fold, Some(2));
    chain.output_set("audio-channels", "auto-safe", start);
    assert_eq!(chain.fold, None, "asked again");
}

#[cfg(target_os = "macos")]
#[test]
fn moving_between_screens_swaps_the_hdr_options_once() {
    let mut screen = Screen {
        low: false,
        hint: "auto".into(),
    };
    let text = |changes: Vec<(String, PropertyValue)>| -> Vec<(String, String)> {
        (changes.into_iter())
            .map(|(name, value)| match value {
                PropertyValue::String(value) => (name, value),
                _ => panic!("{name} is not text"),
            })
            .collect()
    };
    assert!(screen.moved(false).is_empty());
    let low = text(screen.moved(true));
    assert!(low.contains(&("target-colorspace-hint".into(), "no".into())));
    assert!(low.contains(&("tone-mapping".into(), "bt.2390".into())));
    assert!(screen.moved(true).is_empty());
    // What was asked for meanwhile is what the brighter screen gets.
    screen.asked(
        "target-colorspace-hint",
        &PropertyValue::String("yes".into()),
    );
    let high = text(screen.moved(false));
    assert!(high.contains(&("target-colorspace-hint".into(), "yes".into())));
    assert!(high.contains(&("tone-mapping".into(), "auto".into())));
    assert!(high.contains(&("hdr-reference-white".into(), "auto".into())));
}

/// Half a second with the same loud tone in every channel, the worst there is to fold: 5.1 for
/// six channels, 7.1 for eight.
#[cfg(any(windows, target_os = "macos"))]
fn loud_surround(path: &Path, channels: u16, seconds: f64) {
    let rate = 48_000_u32;
    let samples: Vec<u8> = (0..(f64::from(rate) * seconds) as u32)
        .flat_map(|index| {
            let tone = (f64::from(index) / f64::from(rate) * 440.0 * std::f64::consts::TAU).sin();
            vec![((tone * 0.9 * 32767.0) as i16).to_le_bytes(); channels.into()]
        })
        .flatten()
        .collect();
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + samples.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(channels.to_le_bytes());
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * u32::from(channels) * 2).to_le_bytes());
    wav.extend((channels * 2).to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend((samples.len() as u32).to_le_bytes());
    wav.extend(samples);
    std::fs::write(path, wav).unwrap();
}

/// The highest sample the real mpv writes to an output of this layout, through `filter`.
#[cfg(any(windows, target_os = "macos"))]
fn peak(api: &Arc<Api>, film: &Path, layout: &str, filter: Option<String>) -> f32 {
    let out = film.with_extension("out");
    let mut extra: Vec<(String, String)> = [
        ("vo", "null"),
        ("ao", "pcm"),
        ("ao-pcm-waveheader", "no"),
        ("ao-pcm-file", out.to_str().unwrap()),
        ("audio-format", "float"),
        ("audio-channels", layout),
        ("keep-open", "no"),
    ]
    .map(|(name, value)| (name.into(), value.into()))
    .into();
    extra.extend(filter.map(|filter| ("af".into(), filter)));
    let client = api.create(None).unwrap();
    client
        .initialize(&PlayerOptions { wid: None, extra })
        .unwrap();
    client
        .command(&["loadfile".into(), film.to_str().unwrap().into()])
        .unwrap();
    let mut properties = Properties::default();
    let deadline = Instant::now() + Duration::from_secs(15);
    let ended = |event: &PlayerEvent| matches!(event, PlayerEvent::EndFile { .. });
    while !client
        .receive(&mut properties, IDLE)
        .events
        .iter()
        .any(ended)
    {
        assert!(Instant::now() < deadline, "the film never ended");
    }
    drop(client);
    let samples = std::fs::read(&out).unwrap();
    assert!(samples.len() > 48_000, "only {} bytes", samples.len());
    samples
        .as_chunks::<4>()
        .0
        .iter()
        .map(|sample| f32::from_le_bytes(*sample).abs())
        .fold(0.0, f32::max)
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn folded_and_boosted_surround_never_clips() {
    let Some(directory) = std::env::var_os("PANORAMA_LIBMPV_DIR") else {
        eprintln!("SKIPPED libmpv integration test: PANORAMA_LIBMPV_DIR is unset");
        return;
    };
    let api = Api::load(Some(Path::new(&directory))).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let film = scratch.path().join("surround.wav");
    loud_surround(&film, 6, 0.5);
    let raw = peak(&api, &film, "stereo", None);
    assert!(raw > 1.5, "mpv's own fold peaks at {raw}");
    for (night, boost) in [(false, false), (true, false), (false, true), (true, true)] {
        let peak = peak(&api, &film, "stereo", audio_filter(Some(2), night, boost));
        assert!(
            (0.5..=0.96).contains(&peak),
            "night={night} boost={boost} peaks at {peak}"
        );
    }
    for (source, layout, fold) in [(8, "5.1", 6), (8, "stereo", 2), (6, "mono", 1)] {
        loud_surround(&film, source, 0.5);
        let peak = peak(&api, &film, layout, audio_filter(Some(fold), true, true));
        assert!(
            (0.5..=0.96).contains(&peak),
            "{source} channels into {layout} peak at {peak}"
        );
    }
}

/// The same through the worker, with the boost asked for before the film opens. The sink is a
/// pipe read at ten times playing speed: paced like a device, yet far enough along well inside
/// [`SETTLE`] that a fold waiting for it is heard. What plays before the chain goes on is mpv's
/// own fold; from there on nothing may be louder than the limiter lets through.
#[cfg(target_os = "macos")]
#[test]
fn a_boost_asked_for_before_surround_starts_never_clips() {
    use std::io::Read;
    // One second of stereo floats.
    const SECOND: usize = 48_000 * 2 * 4;
    let Some(directory) = std::env::var_os("PANORAMA_LIBMPV_DIR") else {
        eprintln!("SKIPPED libmpv integration test: PANORAMA_LIBMPV_DIR is unset");
        return;
    };
    let api = Api::load(Some(Path::new(&directory))).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let film = scratch.path().join("surround.wav");
    let out = film.with_extension("out");
    loud_surround(&film, 6, 8.0);
    let raw = peak(&api, &film, "stereo", None);
    std::fs::remove_file(&out).unwrap();
    let made = std::process::Command::new("mkfifo").arg(&out).status();
    assert!(made.unwrap().success());
    let reader = {
        let out = out.clone();
        thread::spawn(move || {
            let mut pipe = std::fs::File::open(out).unwrap();
            let (mut samples, mut chunk) = (Vec::new(), vec![0; SECOND / 10]);
            while pipe.read_exact(&mut chunk).is_ok() {
                samples.extend_from_slice(&chunk);
                thread::sleep(Duration::from_millis(10));
            }
            samples
        })
    };
    let extra = [
        ("vo", "null"),
        ("ao", "pcm"),
        ("ao-pcm-waveheader", "no"),
        ("ao-pcm-file", out.to_str().unwrap()),
        ("audio-format", "float"),
        ("audio-channels", "stereo"),
        ("keep-open", "no"),
    ]
    .map(|(name, value)| (name.into(), value.into()))
    .into();
    let (commands, incoming) = mpsc::channel();
    let (updates, events) = mpsc::channel();
    let stopping = Arc::new(AtomicBool::new(false));
    let worker = {
        let stopping = stopping.clone();
        let options = PlayerOptions { wid: None, extra };
        thread::spawn(move || {
            let wake = Arc::new(Wake::default());
            drop(run(api, options, incoming, updates.into(), stopping, wake));
        })
    };
    let wait = |wanted: fn(&PlayerEvent) -> bool| {
        while !wanted(&events.recv_timeout(Duration::from_secs(15)).unwrap()) {}
    };
    commands
        .send(Request::Processing {
            night: false,
            boost: true,
        })
        .unwrap();
    let film = film.to_str().unwrap().to_owned();
    commands
        .send(Request::Command(vec!["loadfile".into(), film]))
        .unwrap();
    wait(|event| matches!(event, PlayerEvent::EndFile { .. }));
    stopping.store(true, Ordering::Release);
    worker.join().unwrap();
    let samples = reader.join().unwrap();
    let peaks: Vec<f32> = (samples.chunks(SECOND / 10))
        .map(|window| {
            (window.as_chunks::<4>().0.iter())
                .map(|sample| f32::from_le_bytes(*sample).abs())
                .fold(0.0, f32::max)
        })
        .skip_while(|peak| (peak - raw).abs() < 0.05)
        .collect();
    assert!(peaks.len() > 20, "the chain never took hold: {peaks:?}");
    assert!(
        peaks.iter().all(|peak| *peak <= 0.96),
        "clips once the chain is on: {peaks:?}"
    );
}
