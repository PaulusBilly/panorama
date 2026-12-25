use super::*;

const GB: u64 = 1 << 30;

fn capable() -> Device {
    Device {
        cores: Some(12),
        memory_bytes: Some(32 * GB),
        gpu: Some(Gpu {
            name: "GPU".into(),
            ..Default::default()
        }),
        decoders: Decoders {
            h264: Some(true),
            hevc: Some(true),
            ..Default::default()
        },
    }
}

fn automatic(device: Device) -> Current {
    let current = Current::default();
    current.detected(device, None);
    current
}

fn pressed(current: &Current, pressure: Option<Pressure>, times: u32) -> Decision {
    for _ in 0..times {
        current.sampled(Sample {
            pressure,
            ..Default::default()
        });
    }
    current.decision()
}

#[test]
fn automatic_rates_only_what_is_reported() {
    let rated = |change: fn(&mut Device)| {
        let mut device = capable();
        change(&mut device);
        let (profile, reason) = rate(&device);
        (profile, reason)
    };
    use Profile::*;
    assert_eq!(rated(|_| {}), (High, Reason::Capable));
    assert_eq!(rate(&Device::default()), (Balanced, Reason::Unknown));
    for (change, expected) in [
        (
            (|d: &mut Device| d.memory_bytes = None) as fn(&mut Device),
            (Balanced, Reason::Unknown),
        ),
        (|d| d.cores = None, (Balanced, Reason::Unknown)),
        (|d| d.gpu = None, (Balanced, Reason::Unknown)),
        (|d| d.decoders.h264 = None, (Balanced, Reason::Unknown)),
        // Plenty of memory says nothing about HEVC.
        (|d| d.decoders.hevc = None, (Balanced, Reason::Typical)),
        (
            |d| d.memory_bytes = Some(8 * GB),
            (Balanced, Reason::Typical),
        ),
        (
            |d| d.memory_bytes = Some(4 * GB),
            (Compatibility, Reason::LittleMemory),
        ),
        (|d| d.cores = Some(2), (Compatibility, Reason::FewCores)),
        (
            |d| d.decoders.h264 = Some(false),
            (Compatibility, Reason::NoVideoDecoder),
        ),
        (
            |d| d.gpu.as_mut().unwrap().software = true,
            (Compatibility, Reason::SoftwareGraphics),
        ),
        (
            |d| d.gpu.as_mut().unwrap().old = true,
            (Compatibility, Reason::OldGraphics),
        ),
    ] {
        assert_eq!(rated(change), expected);
    }
}

#[test]
fn each_profile_sets_its_budgets() {
    let current = Current::default();
    for (choice, mib, trailers, hover) in [
        (Choice::Compatibility, 64, false, Hover::Off),
        (Choice::Balanced, 128, true, Hover::Film),
        (Choice::High, 256, true, Hover::Neighbours),
    ] {
        current.choose(choice, true);
        let decision = current.decision();
        assert_eq!(decision.video_buffer(), mib << 20);
        assert_eq!(decision.artwork(), (mib as usize) << 20);
        assert_eq!((decision.trailers, decision.hover()), (trailers, hover));
    }
}

#[test]
fn memory_pressure_lowers_budgets_at_once_and_returns_them_slowly() {
    let current = automatic(capable());
    let elevated = pressed(&current, Some(Pressure::Elevated), 1);
    assert_eq!(elevated.video_buffer(), 128 << 20);
    assert!(elevated.trailers);
    assert_eq!(elevated.profile, Profile::High, "rendering is not memory");
    let critical = pressed(&current, Some(Pressure::Critical), 1);
    assert_eq!(critical.video_buffer(), 64 << 20);
    assert!(!critical.trailers);
    assert_eq!(
        pressed(&current, Some(Pressure::Normal), Gauge::CALM - 1),
        critical
    );
    // A failed reading neither counts as calm nor as pressure.
    assert_eq!(pressed(&current, None, 50), critical);
    assert_eq!(
        pressed(&current, Some(Pressure::Normal), 1).video_buffer(),
        256 << 20
    );
}

#[test]
fn an_explicit_choice_ignores_every_measurement() {
    for choice in [Choice::Compatibility, Choice::Balanced, Choice::High] {
        let current = automatic(Device {
            memory_bytes: Some(2 * GB),
            ..Default::default()
        });
        current.choose(choice, true);
        let chosen = current.decision();
        current.strained(Stage::Drawing, Traits::parse("Film 2160p HEVC"));
        assert_eq!(pressed(&current, Some(Pressure::Critical), 3), chosen);
        assert_eq!(chosen.reason, Reason::Chosen);
        assert!(current.taste(Video::Auto).strained.is_empty());
    }
}

#[test]
fn slow_drawing_lightens_rendering_and_slow_decoding_only_the_source() {
    let source = Traits::parse("Film 2160p HEVC");
    let current = automatic(capable());
    current.strained(Stage::Decoding, source);
    assert_eq!(current.decision().profile, Profile::High);
    assert_eq!(current.taste(Video::Auto).strained, [source]);
    current.strained(Stage::Drawing, source);
    assert_eq!(current.decision().profile, Profile::Balanced);
    assert_eq!(current.decision().reason, Reason::DroppedFrames);
    current.strained(Stage::Drawing, source);
    assert_eq!(current.decision().profile, Profile::Compatibility);
    // A new choice starts clean.
    current.choose(Choice::High, true);
    current.choose(Choice::Automatic, true);
    assert_eq!(current.decision().profile, Profile::High);
}

#[test]
fn the_renderer_and_the_decoder_follow_their_own_settings() {
    let current = Current::new(Choice::Compatibility, true);
    // Every profile draws with GPU Next, which alone draws every kind of Dolby Vision.
    for output in Video::ALL {
        assert_eq!(
            current.setup(output),
            (
                Setup {
                    renderer: Renderer::GpuNext,
                    hardware: true
                },
                Detail::Fast
            )
        );
    }
    assert!(!current.taste(Video::Auto).legacy_renderer);
    current.choose(Choice::High, false);
    let (high, detail) = current.setup(Video::Auto);
    assert_eq!(
        (high.renderer, high.hardware, detail),
        (Renderer::GpuNext, false, Detail::Fine)
    );
    current.renderer_failed(Renderer::GpuNext);
    let (replaced, _) = current.setup(Video::Auto);
    assert_eq!(
        (replaced.renderer, replaced.hardware),
        (Renderer::Gpu, false)
    );
    assert!(current.taste(Video::Auto).legacy_renderer);
    // The stand-in failed as well, and GPU Next drew after all.
    current.renderer_failed(Renderer::Gpu);
    assert_eq!(current.setup(Video::Auto).0.renderer, Renderer::GpuNext);
}

#[test]
fn the_recommendation_knows_what_the_user_turned_off() {
    let current = automatic(capable());
    current.sampled(Sample {
        hdr: Some(true),
        ..Default::default()
    });
    let taste = current.taste(Video::Auto);
    assert_eq!((taste.hdr, taste.decoders.hevc), (Some(true), Some(true)));
    assert_eq!(taste.decoders.av1, None, "not reported is not unsupported");
    assert_eq!(current.taste(Video::Sdr).hdr, Some(false));
    current.choose(Choice::Automatic, false);
    assert_eq!(current.taste(Video::Auto).decoders, Decoders::OFF);
}

#[test]
fn decoder_support_is_claimed_only_when_both_depths_agree() {
    let decoders = Decoders {
        hevc: Some(true),
        hevc_10bit: Some(false),
        vp9: Some(true),
        ..Default::default()
    };
    assert_eq!(decoders.decodes(Codec::Hevc, Some(true)), Some(false));
    assert_eq!(decoders.decodes(Codec::Hevc, None), None);
    assert_eq!(decoders.decodes(Codec::Vp9, Some(true)), None);
    assert_eq!(decoders.decodes(Codec::Av1, None), None);
    assert_eq!(decoders.summary().as_deref(), Some("HEVC, VP9"));
    assert_eq!(Decoders::default().summary(), None);
}

#[test]
fn only_sustained_drops_in_steady_playback_count() {
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let drops = |output, decoder| DroppedFrames {
        output: Some(output),
        decoder: Some(decoder),
    };
    let fps = Some(24.0);
    let run = |end: DroppedFrames, fps, pause: bool| {
        let mut smooth = Smoothness::default();
        assert_eq!(smooth.observe(at(0), drops(10, 0), fps, true), None);
        assert_eq!(smooth.observe(at(15), drops(10, 0), fps, !pause), None);
        smooth.observe(at(30), end, fps, true)
    };
    // 30 seconds at 24 fps is 720 frames; a twentieth is 36.
    assert_eq!(run(drops(60, 0), fps, false), Some(Stage::Drawing));
    assert_eq!(run(drops(10, 50), fps, false), Some(Stage::Decoding));
    assert_eq!(run(drops(20, 0), fps, false), None);
    assert_eq!(run(drops(60, 0), fps, true), None, "a pause starts over");
    assert_eq!(run(drops(60, 0), None, false), None);
    assert_eq!(run(drops(0, 0), fps, false), None, "a new file");
    let unknown = DroppedFrames {
        output: Some(900),
        decoder: None,
    };
    assert_eq!(run(unknown, fps, false), None);
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn this_computer_reports_its_processor_and_memory() {
    let (device, sample) = (detect(), sample());
    let total = device.memory_bytes.expect("memory");
    assert!(device.cores.is_some_and(|cores| cores > 0));
    assert!(total > GB);
    assert!(sample.available_bytes.is_none_or(|bytes| bytes <= total));
}

#[test]
fn drawing_follows_the_graphics_card_and_dropped_frames() {
    let with = |dedicated, cores| {
        automatic(Device {
            cores: Some(cores),
            gpu: Some(Gpu {
                dedicated: Some(dedicated),
                ..Default::default()
            }),
            ..capable()
        })
    };
    let detail = |current: &Current| current.setup(Video::Auto).1;
    let slow = Traits::parse("Film 2160p HEVC");

    let integrated = with(128 << 20, 8);
    // Buffers still follow the computer; only the drawing is lighter.
    assert_eq!(integrated.decision().profile, Profile::High);
    assert_eq!(detail(&integrated), Detail::Integrated);
    integrated.strained(Stage::Drawing, slow);
    assert_eq!(integrated.decision().profile, Profile::Balanced);
    assert_eq!(detail(&integrated), Detail::Fast);
    // A chosen profile is kept as chosen.
    integrated.choose(Choice::High, true);
    assert_eq!(detail(&integrated), Detail::Fine);
    integrated.choose(Choice::Balanced, true);
    assert_eq!(detail(&integrated), Detail::Standard);

    let discrete = with(8 * GB, 8);
    assert_eq!(detail(&discrete), Detail::Sharp);
    discrete.strained(Stage::Drawing, slow);
    assert_eq!(detail(&discrete), Detail::Standard);

    let balanced = with(8 * GB, 4);
    assert_eq!(balanced.decision().profile, Profile::Balanced);
    assert_eq!(detail(&balanced), Detail::Measured);
    assert_eq!(balanced.setup(Video::Hdr).1, Detail::Standard);

    // A Mac doesn't report memory of the GPU's own.
    let mac = automatic(capable());
    assert_eq!(detail(&mac), Detail::Fine);
    mac.choose(Choice::Balanced, true);
    assert_eq!(detail(&mac), Detail::Standard);
}

fn with_driver(name: &str, driver: Option<&str>) -> Device {
    let mut device = capable();
    device.gpu = Some(Gpu {
        name: name.into(),
        driver: driver.map(Into::into),
        ..Default::default()
    });
    device
}

/// What one run that fell back on both counts leaves for the next.
fn saved_fallback() -> Vec<u8> {
    let first = Current::default();
    first.detected(with_driver("GPU", Some("1.0")), None);
    assert_eq!(first.unsaved_fallback(), None);
    first.renderer_failed(Renderer::GpuNext);
    first.decoder_hung();
    let bytes = first.unsaved_fallback().unwrap();
    assert_eq!(first.unsaved_fallback(), None, "saved once");
    bytes
}

fn drawn(current: &Current) -> (Renderer, bool) {
    let (setup, _) = current.setup(Video::Auto);
    (setup.renderer, setup.hardware)
}

const FELL_BACK: (Renderer, bool) = (Renderer::Gpu, false);
const USUAL: (Renderer, bool) = (Renderer::GpuNext, true);

#[test]
fn a_fallback_outlives_a_restart_on_the_same_card_and_driver() {
    let next = Current::default();
    next.restore_fallback(Some(&saved_fallback()));
    assert_eq!(drawn(&next), FELL_BACK, "before the card is known");
    next.detected(with_driver("GPU", Some("1.0")), None);
    assert_eq!(drawn(&next), FELL_BACK);
    assert_eq!(next.unsaved_fallback(), None);
}

#[test]
fn another_driver_or_card_clears_a_fallback() {
    for device in [
        with_driver("GPU", Some("1.1")),
        with_driver("Other", Some("1.0")),
    ] {
        let next = Current::default();
        next.restore_fallback(Some(&saved_fallback()));
        next.detected(device, None);
        assert_eq!(drawn(&next), USUAL);
        assert_eq!(next.unsaved_fallback().as_deref(), Some(&b"null"[..]));
    }
}

#[test]
fn an_unknown_driver_neither_uses_nor_loses_a_fallback() {
    for device in [Device::default(), with_driver("GPU", None)] {
        let next = Current::default();
        next.restore_fallback(Some(&saved_fallback()));
        next.detected(device, None);
        assert_eq!(drawn(&next), USUAL);
        // A failure still counts until Panorama closes.
        next.renderer_failed(Renderer::GpuNext);
        assert_eq!(drawn(&next).0, Renderer::Gpu);
        assert_eq!(next.unsaved_fallback(), None);
    }
    // Where drivers come with the system, its version stands for theirs.
    let mac = Current::default();
    mac.detected(with_driver("GPU", None), Some("26.1".into()));
    mac.renderer_failed(Renderer::GpuNext);
    assert!(mac.unsaved_fallback().is_some());
    for damaged in [None, Some(&b"null"[..]), Some(b"{}"), Some(b"\xff")] {
        let next = Current::default();
        next.restore_fallback(damaged);
        assert_eq!(drawn(&next), USUAL);
    }
}

#[test]
fn asking_for_hardware_decoding_or_another_profile_tries_again() {
    let next = Current::default();
    next.restore_fallback(Some(&saved_fallback()));
    next.detected(with_driver("GPU", Some("1.0")), None);
    next.choose(Choice::Automatic, false);
    next.choose(Choice::Automatic, true);
    assert_eq!(drawn(&next), (Renderer::Gpu, true));
    next.choose(Choice::High, true);
    assert_eq!(drawn(&next), USUAL);
    assert_eq!(next.unsaved_fallback().as_deref(), Some(&b"null"[..]));
}

#[test]
fn automatic_plays_no_trailers_on_a_balanced_integrated_gpu_but_keeps_them_on_macs() {
    let with = |dedicated| {
        automatic(Device {
            cores: Some(4),
            gpu: Some(Gpu {
                dedicated,
                ..Default::default()
            }),
            ..capable()
        })
    };
    // Integrated on Windows (< 1 GiB dedicated memory): trailers stay off on Automatic.
    let integrated = with(Some(128 << 20));
    assert_eq!(integrated.decision().profile, Profile::Balanced);
    assert!(!integrated.decision().trailers);
    // Asked for by name, Balanced plays them.
    integrated.choose(Choice::Balanced, true);
    assert!(integrated.decision().trailers);

    // Unified-memory Macs report `dedicated: None` and keep trailers on in Balanced.
    let mac = with(None);
    assert_eq!(mac.decision().profile, Profile::Balanced);
    assert!(mac.decision().trailers);

    assert!(with(Some(8 * GB)).decision().trailers);
    assert!(automatic(capable()).decision().trailers, "High keeps them");
}
