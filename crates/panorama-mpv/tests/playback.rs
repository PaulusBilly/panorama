#![cfg(any(windows, target_os = "macos"))]
use panorama_mpv::{
    EndReason, Mpv, MpvError, Player, PlayerEvent, PlayerOptions, SeekMode, TrackKind,
};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

fn player(extra: &[(&str, &str)]) -> Option<(Player, Receiver<PlayerEvent>)> {
    let Some(directory) = std::env::var_os("PANORAMA_LIBMPV_DIR") else {
        eprintln!("SKIPPED libmpv integration test: PANORAMA_LIBMPV_DIR is unset");
        return None;
    };
    eprintln!("Running libmpv integration test with the configured runtime");
    // Match the app's process-wide runtime lifetime across player teardown.
    static LIBRARY: std::sync::OnceLock<panorama_mpv::MpvLibrary> = std::sync::OnceLock::new();
    let library =
        LIBRARY.get_or_init(|| Mpv::load_library(Some(&PathBuf::from(directory))).unwrap());
    let mut options = PlayerOptions {
        wid: None,
        extra: vec![
            ("vo".into(), "null".into()),
            ("ao".into(), "null".into()),
            ("keep-open".into(), "no".into()),
            ("http-proxy".into(), "".into()),
        ],
    };
    options
        .extra
        .extend(extra.iter().map(|&(k, v)| (k.into(), v.into())));
    let mut player = library.create(options).unwrap();
    let events = player.events().unwrap();
    wait(&events, |event| *event == PlayerEvent::Ready);
    Some((player, events))
}

fn wait(
    events: &Receiver<PlayerEvent>,
    mut predicate: impl FnMut(&PlayerEvent) -> bool,
) -> PlayerEvent {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        assert!(
            !matches!(event, PlayerEvent::Error(_)),
            "runtime error: {event:?}"
        );
        if predicate(&event) {
            return event;
        }
    }
}

fn close(player: Player) {
    let started = Instant::now();
    let completion = player.close();
    assert!(started.elapsed() < Duration::from_millis(200));
    assert_eq!(
        completion.recv_timeout(Duration::from_secs(3)).unwrap(),
        Ok(())
    );
}

/// Five seconds of 30 fps Y4M video and an 8 kHz WAV tone; every libmpv build demuxes
/// both, unlike `av://lavfi`, which needs libavdevice.
fn media() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let (width, height, frames) = (64, 48, 150);
    let mut video = format!("YUV4MPEG2 W{width} H{height} F30:1 Ip A1:1 C420jpeg\n").into_bytes();
    for frame in 0..frames {
        video.extend_from_slice(b"FRAME\n");
        video.extend(std::iter::repeat_n(
            (frame * 255 / frames) as u8,
            width * height,
        ));
        video.extend(std::iter::repeat_n(128, width * height / 2));
    }
    let samples: Vec<u8> = (0..8000 * 5)
        .flat_map(|i| {
            (((i as f64 * 440.0 / 8000.0 * std::f64::consts::TAU).sin() * 8000.0) as i16)
                .to_le_bytes()
        })
        .collect();
    let mut audio = b"RIFF".to_vec();
    audio.extend((36 + samples.len() as u32).to_le_bytes());
    audio.extend(b"WAVEfmt ");
    for field in [16u32, 1 | 1 << 16, 8000, 16000, 2 | 16 << 16] {
        audio.extend(field.to_le_bytes());
    }
    audio.extend(b"data");
    audio.extend((samples.len() as u32).to_le_bytes());
    audio.extend(samples);
    let (video_path, audio_path) = (
        directory.path().join("clip.y4m"),
        directory.path().join("tone.wav"),
    );
    std::fs::write(&video_path, video).unwrap();
    std::fs::write(&audio_path, audio).unwrap();
    (directory, video_path, audio_path)
}

#[test]
fn generated_media_clock_pause_seek_tracks_eof_and_close() {
    let (_media, video, audio) = media();
    let Some((player, events)) = player(&[("audio-files", audio.to_str().unwrap())]) else {
        return;
    };
    player.load(video.to_str().unwrap()).unwrap();
    let mut saw_video = false;
    let mut saw_audio = false;
    let mut shown = false;
    let mut first_time = None;
    let mut advanced = false;
    let mut last = 0.0;
    let deadline = Instant::now() + Duration::from_secs(15);
    while !(saw_video && saw_audio && shown && advanced) {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        match event {
            PlayerEvent::PlaybackRestart => shown = true,
            PlayerEvent::TrackList(tracks) => {
                saw_video |= tracks.iter().any(|track| track.kind == TrackKind::Video);
                saw_audio |= tracks.iter().any(|track| track.kind == TrackKind::Audio);
            }
            PlayerEvent::TimePos(Some(time)) => {
                let first = *first_time.get_or_insert(time);
                advanced |= time - first >= 0.3;
                last = time;
            }
            PlayerEvent::Error(error) => panic!("generated media failed: {error}"),
            PlayerEvent::EndFile { reason, .. } => panic!("ended before checks: {reason:?}"),
            _ => {}
        }
    }
    player.set_property("audio-delay", -0.15_f64).unwrap();
    player.set_property("audio-delay", 0.0_f64).unwrap();
    player.set_pause(true).unwrap();
    let next = || {
        events
            .recv_timeout(Duration::from_secs(15))
            .map(|event| {
                assert!(!matches!(event, PlayerEvent::Error(_)), "{event:?}");
                event
            })
            .unwrap()
    };
    loop {
        match next() {
            PlayerEvent::TimePos(Some(time)) => last = time,
            PlayerEvent::Pause(true) => break,
            _ => {}
        }
    }
    thread::sleep(Duration::from_millis(500));
    player.set_pause(false).unwrap();
    while next() != PlayerEvent::Pause(false) {}
    let resumed = loop {
        if let PlayerEvent::TimePos(Some(time)) = next() {
            break time;
        }
    };
    assert!(
        resumed - last < 0.1,
        "paused clock advanced: {last} -> {resumed}"
    );
    player.set_pause(true).unwrap();
    wait(&events, |event| *event == PlayerEvent::Pause(true));
    player.seek(2.0, SeekMode::Absolute).unwrap();
    wait(
        &events,
        |event| matches!(event, PlayerEvent::TimePos(Some(t)) if (t - 2.0).abs() < 0.3),
    );
    player.seek(-0.5, SeekMode::Relative).unwrap();
    wait(
        &events,
        |event| matches!(event, PlayerEvent::TimePos(Some(t)) if (t - 1.5).abs() < 0.3),
    );
    player.set_pause(false).unwrap();
    wait(&events, |event| *event == PlayerEvent::Pause(false));
    wait(&events, |event| {
        matches!(
            event,
            PlayerEvent::EndFile {
                reason: EndReason::Eof,
                ..
            }
        )
    });
    close(player);
    wait(&events, |event| *event == PlayerEvent::Shutdown);
}

#[test]
fn unreachable_url_error_is_redacted_and_close_is_prompt() {
    let Some((player, events)) = player(&[]) else {
        return;
    };
    let url = "http://127.0.0.1:1/x?session=private-token";
    player.load(url).unwrap();
    let event = wait(&events, |event| {
        matches!(
            event,
            PlayerEvent::EndFile {
                reason: EndReason::Error(_),
                ..
            }
        )
    });
    let PlayerEvent::EndFile {
        reason: EndReason::Error(error),
        ..
    } = event
    else {
        unreachable!()
    };
    for message in [error.to_string(), format!("{error:?}")] {
        assert!(!message.contains(url));
        assert!(!message.contains("private-token"));
        assert!(!message.contains("127.0.0.1"));
    }
    assert!(matches!(error, MpvError::Loading | MpvError::Demuxer));
    close(player);
    wait(&events, |event| *event == PlayerEvent::Shutdown);
}

#[test]
fn close_while_network_load_is_pending_is_bounded() {
    let Some((player, events)) = player(&[]) else {
        return;
    };
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://{}/x?session=private-token",
        server.local_addr().unwrap()
    );
    server.set_nonblocking(true).unwrap();
    let (received, request) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let server_thread = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        let connection = loop {
            match server.accept() {
                Ok((connection, _)) => break connection,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "mpv never connected");
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("accept failed: {error}"),
            }
        };
        connection.set_nonblocking(false).unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut connection = BufReader::new(connection);
        let mut line = String::new();
        connection.read_line(&mut line).unwrap();
        assert!(line.starts_with("GET /x?session=private-token HTTP/"));
        loop {
            line.clear();
            assert_ne!(connection.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
        }
        received.send(()).unwrap();
        let _ = held.recv_timeout(Duration::from_secs(15));
        drop(connection);
    });
    player.load(&url).unwrap();
    request.recv_timeout(Duration::from_secs(15)).unwrap();
    let started = Instant::now();
    let completion = player.close();
    assert!(started.elapsed() < Duration::from_millis(200));
    let deadline = Duration::from_millis(2250);
    assert_eq!(completion.recv_timeout(deadline).unwrap(), Ok(()));
    assert!(started.elapsed() < deadline);
    loop {
        let event = events.recv_timeout(Duration::from_secs(3)).unwrap();
        let mut messages = vec![format!("{event:?}")];
        match &event {
            PlayerEvent::Error(error)
            | PlayerEvent::EndFile {
                reason: EndReason::Error(error),
                ..
            } => messages.push(error.to_string()),
            _ => {}
        }
        for message in messages {
            assert!(!message.contains(&url));
            assert!(!message.contains("private-token"));
            assert!(!message.contains("127.0.0.1"));
        }
        if event == PlayerEvent::Shutdown {
            break;
        }
    }
    drop(release);
    server_thread.join().unwrap();
}

#[test]
fn extra_options_cannot_reach_wid_or_load_configuration() {
    let Some(directory) = std::env::var_os("PANORAMA_LIBMPV_DIR") else {
        eprintln!("SKIPPED libmpv integration test: PANORAMA_LIBMPV_DIR is unset");
        return;
    };
    let library = Mpv::load_library(Some(&PathBuf::from(directory))).unwrap();
    for name in ["wid", "include", "config", "config-dir", "profile"] {
        let options = PlayerOptions {
            wid: None,
            extra: vec![(name.into(), "1".into())],
        };
        assert_eq!(
            library.create(options).err(),
            Some(MpvError::InvalidArgument),
            "{name}"
        );
    }
}

#[test]
fn load_at_opens_the_file_at_its_position() {
    let (_media, video, _) = media();
    let Some((player, events)) = player(&[]) else {
        return;
    };
    player.load_at(video.to_str().unwrap(), Some(3.0)).unwrap();
    let PlayerEvent::TimePos(Some(first)) = wait(&events, |event| {
        matches!(event, PlayerEvent::TimePos(Some(_)))
    }) else {
        unreachable!()
    };
    assert!(
        first >= 2.9,
        "playback began at {first}s, not the resume point"
    );
    close(player);
}

#[test]
fn a_subtitle_that_cannot_load_fails_alone() {
    let (_media, video, _) = media();
    let Some((player, events)) = player(&[]) else {
        return;
    };
    player.load(video.to_str().unwrap()).unwrap();
    wait(
        &events,
        |event| matches!(event, PlayerEvent::TrackList(tracks) if !tracks.is_empty()),
    );
    // Nothing listens on port 9 here, so the download is refused at once.
    player
        .add_subtitle("http://127.0.0.1:9/missing.srt", "Addon", "eng")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        assert!(
            !matches!(event, PlayerEvent::Error(_)),
            "a subtitle failure surfaced as a playback error: {event:?}"
        );
        if matches!(event, PlayerEvent::SubtitleFailed { .. }) {
            break;
        }
    }
    close(player);
}

#[test]
fn a_subtitle_that_never_arrives_does_not_hold_pause() {
    let (_media, video, _) = media();
    let Some((player, events)) = player(&[]) else {
        return;
    };
    // A subtitle host that accepts the connection and never answers.
    let host = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = host.local_addr().unwrap().port();
    thread::spawn(move || {
        let mut held = Vec::new();
        for stream in host.incoming().flatten() {
            held.push(stream);
        }
    });
    player.load(video.to_str().unwrap()).unwrap();
    wait(
        &events,
        |event| matches!(event, PlayerEvent::TrackList(tracks) if !tracks.is_empty()),
    );
    player
        .add_subtitle(&format!("http://127.0.0.1:{port}/slow.srt"), "Addon", "eng")
        .unwrap();
    player.set_pause(true).unwrap();
    let paused = Instant::now();
    wait(&events, |event| *event == PlayerEvent::Pause(true));
    assert!(
        paused.elapsed() < Duration::from_secs(2),
        "pause waited {:?} on the subtitle download",
        paused.elapsed()
    );
    close(player);
}

#[test]
fn a_seek_mpv_refuses_is_not_a_playback_error() {
    let (_media, video, _) = media();
    let Some((player, events)) = player(&[]) else {
        return;
    };
    player.seek(30.0, SeekMode::Absolute).unwrap();
    // Nothing is open to seek in: mpv refuses, and says so, without failing playback.
    wait(&events, |event| matches!(event, PlayerEvent::SeekRefused));
    player.load_at(video.to_str().unwrap(), Some(1.0)).unwrap();
    wait(&events, |event| {
        matches!(event, PlayerEvent::TimePos(Some(_)))
    });
    close(player);
}

#[test]
fn device_language_and_buffer_controls_initialize_together() {
    let Some((player, _events)) = player(&[
        ("sid", "no"),
        ("alang", "id,ind,en,eng"),
        ("cache-secs", "120"),
        ("cache-pause-wait", "4"),
    ]) else {
        return;
    };
    close(player);
}

#[test]
fn software_playback_reports_the_active_decoder() {
    let (_media, video, _) = media();
    let Some((player, events)) = player(&[("hwdec", "no")]) else {
        return;
    };
    player.load(video.to_str().unwrap()).unwrap();
    let mut decoder = None;
    wait(&events, |event| {
        if let PlayerEvent::HwdecCurrent(value) = event {
            decoder = value.clone();
        }
        matches!(event, PlayerEvent::TimePos(Some(time)) if *time > 0.25)
    });
    close(player);
    assert_eq!(decoder.as_deref(), Some("no"));
}

/// How the test server misbehaves.
#[derive(Clone, Copy)]
struct Fault {
    /// Serve byte ranges.
    ranged: bool,
    /// Close the connection this many bytes into the first successful response.
    cut: Option<usize>,
    /// Answer this many requests with 503 before serving any.
    refuse: usize,
}

/// Serves `body` over HTTP/1.1 keep-alive from loopback until the test ends, misbehaving
/// as `fault` says. Returns the URL and the start offset of every request.
fn serve(body: Vec<u8>, fault: Fault) -> (String, Arc<Mutex<Vec<u64>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/clip.y4m", listener.local_addr().unwrap());
    let starts = Arc::new(Mutex::new(Vec::new()));
    let body = Arc::new(body);
    let log = starts.clone();
    thread::spawn(move || {
        for connection in listener.incoming().flatten() {
            let (body, log) = (body.clone(), log.clone());
            thread::spawn(move || {
                let mut reader = BufReader::new(connection.try_clone().unwrap());
                let mut connection = connection;
                loop {
                    let mut start = 0;
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if line == "\r\n" {
                            break;
                        }
                        let lower = line.to_ascii_lowercase();
                        if let Some(range) = lower.strip_prefix("range: bytes=") {
                            start = range.split('-').next().unwrap().trim().parse().unwrap();
                        }
                    }
                    let start = if fault.ranged {
                        start.min(body.len())
                    } else {
                        0
                    };
                    let request = {
                        let mut log = log.lock().unwrap();
                        log.push(start as u64);
                        log.len()
                    };
                    if request <= fault.refuse {
                        let refused =
                            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n";
                        if connection.write_all(refused.as_bytes()).is_err() {
                            return;
                        }
                        continue;
                    }
                    let head = if fault.ranged {
                        format!(
                            "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\n\
                             Content-Range: bytes {start}-{}/{}\r\nContent-Length: {}\r\n\r\n",
                            body.len() - 1,
                            body.len(),
                            body.len() - start
                        )
                    } else {
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len())
                    };
                    let end = match fault.cut {
                        Some(cut) if request == fault.refuse + 1 => (start + cut).min(body.len()),
                        _ => body.len(),
                    };
                    if connection.write_all(head.as_bytes()).is_err()
                        || connection.write_all(&body[start..end]).is_err()
                        || end < body.len()
                    {
                        return;
                    }
                }
            });
        }
    });
    (url, starts)
}

/// Plays `url` with the direct options until the file ends; returns the furthest time.
fn play_direct(url: &str) -> f64 {
    let Some((player, events)) = player(panorama_mpv::DIRECT_HTTP_OPTIONS) else {
        return 0.0;
    };
    player.load(url).unwrap();
    let mut played = 0.0_f64;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            PlayerEvent::TimePos(Some(time)) => played = played.max(time),
            PlayerEvent::EndFile { .. } => break,
            _ => {}
        }
    }
    close(player);
    played
}

fn clip() -> Vec<u8> {
    let (_media, video, _) = media();
    std::fs::read(video).unwrap()
}

#[test]
fn direct_playback_resumes_a_dropped_transfer_from_its_offset() {
    if std::env::var_os("PANORAMA_LIBMPV_DIR").is_none() {
        return eprintln!("SKIPPED libmpv integration test: PANORAMA_LIBMPV_DIR is unset");
    }
    let fault = Fault {
        ranged: true,
        cut: Some(200_000),
        refuse: 0,
    };
    let (url, starts) = serve(clip(), fault);
    let played = play_direct(&url);
    let starts = starts.lock().unwrap().clone();
    assert!(played > 4.5, "playback stopped at {played}s");
    assert!(
        starts.iter().skip(1).any(|start| *start >= 200_000),
        "no request resumed after the cut: {starts:?}"
    );
}

#[test]
fn direct_playback_retries_a_refused_open_a_bounded_number_of_times() {
    if std::env::var_os("PANORAMA_LIBMPV_DIR").is_none() {
        return eprintln!("SKIPPED libmpv integration test: PANORAMA_LIBMPV_DIR is unset");
    }
    let once = Fault {
        ranged: true,
        cut: None,
        refuse: 1,
    };
    let (url, starts) = serve(clip(), once);
    let played = play_direct(&url);
    assert!(played > 4.5, "a single 503 ended playback at {played}s");
    assert_eq!(starts.lock().unwrap()[..2], [0, 0]);

    let always = Fault {
        refuse: usize::MAX,
        ..once
    };
    let (url, starts) = serve(clip(), always);
    let started = Instant::now();
    assert_eq!(play_direct(&url), 0.0);
    assert_eq!(starts.lock().unwrap().len(), 4, "retries were not capped");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn direct_playback_never_restarts_a_source_without_ranges() {
    if std::env::var_os("PANORAMA_LIBMPV_DIR").is_none() {
        return eprintln!("SKIPPED libmpv integration test: PANORAMA_LIBMPV_DIR is unset");
    }
    let fault = Fault {
        ranged: false,
        cut: Some(200_000),
        refuse: 0,
    };
    let (url, starts) = serve(clip(), fault);
    let played = play_direct(&url);
    assert!(played < 4.5, "played past the cut to {played}s");
    assert_eq!(*starts.lock().unwrap(), [0], "the source was fetched again");
}

#[test]
fn light_rendering_and_a_smaller_buffer_are_accepted_and_playback_is_measured() {
    let (_media, video, _) = media();
    let mut extra = panorama_mpv::FAST_RENDER_OPTIONS.to_vec();
    extra.push(("demuxer-max-bytes", "67108864"));
    let Some((player, events)) = player(&extra) else {
        return;
    };
    player.load(video.to_str().unwrap()).unwrap();
    let (mut renderer, mut fps, mut dropped) = (None, None, None);
    wait(&events, |event| {
        match event {
            PlayerEvent::VideoOutput(Some(name)) => renderer = Some(name.clone()),
            PlayerEvent::FrameRate(Some(rate)) => fps = Some(*rate),
            PlayerEvent::FramesDropped(frames) if frames.output.is_some() => {
                dropped = Some(*frames);
            }
            _ => {}
        }
        matches!(event, PlayerEvent::TimePos(Some(time)) if *time > 0.5)
    });
    close(player);
    assert_eq!(renderer.as_deref(), Some("null"));
    assert_eq!(fps, Some(30.0));
    assert!(dropped.is_some(), "mpv counts drops once video plays");
}

/// Two minutes of 30 fps video at about a megabit a second.
fn long_video(directory: &std::path::Path) -> PathBuf {
    let mut video = b"YUV4MPEG2 W64 H48 F30:1 Ip A1:1 C420jpeg\n".to_vec();
    for frame in 0..3600_u32 {
        video.extend_from_slice(b"FRAME\n");
        video.extend(std::iter::repeat_n((frame % 255) as u8, 64 * 48 * 3 / 2));
    }
    let path = directory.join("long.y4m");
    std::fs::write(&path, video).unwrap();
    path
}

/// Playing files, the limits decide what mpv holds: a raise must reach it, not only be queued.
#[test]
fn a_raised_buffer_limit_makes_the_player_hold_more() {
    let directory = tempfile::tempdir().unwrap();
    let video = long_video(directory.path());
    let Some((player, events)) = player(&[("demuxer-max-bytes", "2097152")]) else {
        return;
    };
    player.load(video.to_str().unwrap()).unwrap();
    let held = |events: &Receiver<PlayerEvent>, until: f64, enough: i64| {
        let mut most = 0;
        wait(events, |event| {
            if let PlayerEvent::DemuxerCacheState(cache) = event {
                most = most.max(cache.forward_bytes.unwrap_or(0));
            }
            most >= enough || matches!(event, PlayerEvent::TimePos(Some(time)) if *time > until)
        });
        most
    };
    let small = held(&events, 2.0, i64::MAX);
    assert!((1_000_000..3_000_000).contains(&small), "{small}");
    player.set_buffer_limits(8 << 20, 1 << 20).unwrap();
    let large = held(&events, 8.0, 7_000_000);
    assert!(large >= 7_000_000, "still {large}");
    close(player);
}

/// What a renderer that can't start looks like from outside: the video track is listed and left
/// unselected, with or without sound playing on. Panorama's macOS surface refuses to open
/// without a window, which stands in for a driver that refuses.
#[cfg(target_os = "macos")]
#[test]
fn a_renderer_that_cannot_start_drops_the_video_track() {
    fn lost(event: &PlayerEvent) -> bool {
        let PlayerEvent::TrackList(tracks) = event else {
            return false;
        };
        let mut video = tracks.iter().filter(|track| track.kind == TrackKind::Video);
        video.clone().next().is_some() && !video.any(|track| track.selected)
    }
    let (_media, video, audio) = media();
    for renderer in ["gpu-next", "gpu"] {
        for sound in [true, false] {
            let mut extra = vec![("vo", renderer)];
            if sound {
                extra.push(("audio-files", audio.to_str().unwrap()));
            }
            let Some((player, events)) = player(&extra) else {
                return;
            };
            player.load(video.to_str().unwrap()).unwrap();
            let (mut dropped, mut drawn) = (false, false);
            wait(&events, |event| {
                dropped |= lost(event);
                drawn |= matches!(event, PlayerEvent::VideoOutput(Some(_)));
                match event {
                    PlayerEvent::TimePos(Some(time)) => sound && *time > 0.5,
                    PlayerEvent::EndFile { reason, .. } => {
                        assert!(!sound);
                        assert_eq!(*reason, EndReason::Error(MpvError::NothingToPlay));
                        true
                    }
                    _ => false,
                }
            });
            assert!(dropped && !drawn, "{renderer}, sound: {sound}");
            close(player);
        }
    }
}

#[test]
fn a_clip_whose_frames_nobody_takes_pauses_until_they_are_taken_again() {
    let Some(directory) = std::env::var_os("PANORAMA_LIBMPV_DIR") else {
        return eprintln!("SKIPPED libmpv integration test: PANORAMA_LIBMPV_DIR is unset");
    };
    let fault = Fault {
        ranged: true,
        cut: None,
        refuse: 0,
    };
    let (url, _) = serve(clip(), fault);
    let library = Mpv::load_library(Some(&PathBuf::from(directory))).unwrap();
    let clip = library.clip(&url, 160, 90, None, true).unwrap();
    let watch = |frames: usize| {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut taken = 0;
        while taken < frames {
            assert!(Instant::now() < deadline, "only {taken} frames");
            taken += usize::from(clip.take_frame().is_some());
            thread::sleep(Duration::from_millis(10));
        }
    };
    watch(1);
    thread::sleep(Duration::from_millis(1200));
    let held = clip.position().unwrap();
    for _ in 0..20 {
        let _ = clip.take_frame();
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        clip.position(),
        Some(held),
        "started before explicit resume"
    );
    clip.resume();
    watch(10);
    thread::sleep(Duration::from_millis(1600));
    let paused = clip.position().unwrap();
    thread::sleep(Duration::from_millis(700));
    assert_eq!(clip.position(), Some(paused), "still playing unseen");
    watch(10);
    assert_ne!(clip.position(), Some(paused), "never woke");
}

fn srt(lines: impl IntoIterator<Item = (f64, &'static str)>) -> Vec<u8> {
    let mut out = Vec::new();
    for (index, (at, text)) in lines.into_iter().enumerate() {
        let stamp = |at: f64| {
            let ms = (at * 1_000.0).round() as u64;
            format!("00:00:{:02},{:03}", ms / 1_000, ms % 1_000)
        };
        let (from, to) = (stamp(at), stamp(at + 1.0));
        write!(out, "{}\n{from} --> {to}\n{text}\n\n", index + 1).unwrap();
    }
    out
}

#[test]
fn a_subtitle_from_memory_loads_shows_and_comes_off_again() {
    let (_media, video, _) = media();
    let Some((player, events)) = player(&[]) else {
        return;
    };
    player.load_at(video.to_str().unwrap(), Some(1.0)).unwrap();
    wait(
        &events,
        |event| matches!(event, PlayerEvent::TrackList(tracks) if !tracks.is_empty()),
    );
    // A real film's file is about 200 KB; this one ends in padding to match.
    let mut text = srt([(0.0, "Selamat pagi"), (1.0, "Apa kabar"), (2.0, "Baik")]);
    text.extend(
        format!("4\n00:00:59,000 --> 00:00:59,500\n{}\n", "a ".repeat(6_000))
            .repeat(16)
            .bytes(),
    );
    let source = player.add_subtitle_text(&text, "Addon", "ind").unwrap();
    // One that fails at the same time is told apart.
    player
        .add_subtitle("http://127.0.0.1:9/missing.srt", "Other", "eng")
        .unwrap();
    let mut failed = None;
    let mut id = None;
    wait(&events, |event| {
        match event {
            PlayerEvent::SubtitleFailed { source } => failed = Some(*source),
            PlayerEvent::TrackList(tracks) => {
                id = tracks
                    .iter()
                    .find(|track| track.source == Some(source))
                    .map(|track| {
                        assert!(track.external && !track.selected);
                        assert_eq!(track.title.as_deref(), Some("Addon"));
                        assert_eq!(track.codec.as_deref(), Some("subrip"));
                        track.id
                    })
                    .or(id);
            }
            _ => {}
        }
        failed.is_some() && id.is_some()
    });
    assert_ne!(failed, Some(source));
    let id = id.unwrap();
    player.set_subtitle_track(Some(id)).unwrap();
    wait(
        &events,
        |event| matches!(event, PlayerEvent::SubText(Some(text)) if text == "Apa kabar"),
    );
    player.remove_subtitle(id).unwrap();
    wait(
        &events,
        |event| matches!(event, PlayerEvent::TrackList(tracks) if tracks.iter().all(|track| track.source != Some(source))),
    );
    close(player);
}
