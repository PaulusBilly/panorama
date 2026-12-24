use super::*;

const ALONE: Situation = Situation {
    solo: true,
    hdr: Some(false),
};

fn device(name: &str) -> Device {
    Device {
        name: name.into(),
        label: format!("{name} label"),
    }
}

fn map(settings: &PlaybackSettings) -> Vec<(&'static str, String)> {
    properties(settings, true, ALONE)
}

fn value(settings: &PlaybackSettings, now: Situation, name: &str) -> String {
    (properties(settings, true, now).into_iter())
        .rfind(|(other, _)| *other == name)
        .unwrap()
        .1
}

#[test]
fn defaults_map_to_the_controllers_auto_properties() {
    assert_eq!(
        map(&PlaybackSettings::default()),
        [
            ("audio-spdif", String::new()),
            ("audio-device", "auto".into()),
            ("audio-channels", "auto-safe".into()),
            ("audio-spdif", String::new()),
            ("target-colorspace-hint", "auto".into()),
            ("target-prim", "auto".into()),
            ("target-trc", "auto".into()),
            (
                "target-colorspace-hint-mode",
                if cfg!(target_os = "macos") {
                    "source-dynamic"
                } else {
                    "target"
                }
                .into()
            ),
            ("deinterlace", "auto".into()),
            ("icc-profile-auto", "no".into()),
            ("video-sync", "audio".into()),
        ]
    );
}

#[test]
fn channels_and_sdr_map_to_their_mpv_values() {
    for (channels, expected) in [
        (Channels::Auto, "auto-safe"),
        (Channels::Stereo, "stereo"),
        (Channels::Surround51, "5.1"),
        (Channels::Surround71, "7.1"),
    ] {
        let settings = PlaybackSettings {
            channels,
            ..Default::default()
        };
        assert_eq!(map(&settings)[2].1, expected);
    }
    let sdr = PlaybackSettings {
        video: Video::Sdr,
        ..Default::default()
    };
    let props = map(&sdr);
    assert_eq!(props[4], ("target-colorspace-hint", "no".into()));
    assert_eq!(props[5], ("target-prim", "bt.709".into()));
    assert_eq!(props[6], ("target-trc", "bt.1886".into()));
}

#[test]
fn a_receiver_gets_the_codecs_the_viewer_says_it_takes() {
    let mut settings = PlaybackSettings {
        device: "wasapi/hdmi".into(),
        ..Default::default()
    };
    assert_eq!(map(&settings)[3].1, "", "not opted in");
    settings = with_passthrough(&settings, true);
    assert!(settings.passthrough());
    let props = map(&settings);
    assert_eq!(props[0].1, "", "off while the device changes");
    assert_eq!(props[1].1, "wasapi/hdmi");
    assert_eq!(props[3].1, "ac3,eac3,truehd,dts,dts-hd");

    settings = with_codec(&settings, "truehd", false);
    settings = with_codec(&settings, "dts-hd", false);
    assert!(settings.receiver_takes("dts") && !settings.receiver_takes("dts-hd"));
    assert_eq!(map(&settings)[3].1, "ac3,eac3,dts");
    settings = with_codec(&settings, "truehd", true);
    assert_eq!(map(&settings)[3].1, "ac3,eac3,truehd,dts");
    // Another device's receiver is its own.
    let mut other = with_passthrough(&with_device(&settings, "wasapi/tv"), true);
    assert_eq!(map(&other)[3].1, "ac3,eac3,truehd,dts,dts-hd");
    other = with_device(&other, "wasapi/hdmi");
    assert_eq!(map(&other)[3].1, "ac3,eac3,truehd,dts");
    // Off and on again, it is remembered.
    let off = with_passthrough(&settings, false);
    assert_eq!(map(&off)[3].1, "");
    assert_eq!(with_passthrough(&off, true), settings);

    // One that takes nothing is off, rather than on and silent.
    let none = RECEIVER_CODECS
        .iter()
        .fold(settings, |settings, (codec, _)| {
            with_codec(&settings, codec, false)
        });
    assert!(!none.passthrough());
    assert_eq!(
        map(&with_passthrough(&none, true))[3].1,
        "ac3,eac3,truehd,dts,dts-hd"
    );
}

#[test]
fn the_system_default_is_never_a_receiver() {
    let default = with_passthrough(&PlaybackSettings::default(), true);
    assert!(default.receivers.is_empty());
    assert!(!default.passthrough_available());
}

#[test]
fn the_screen_paces_playback_only_alone_and_without_passthrough() {
    let settings = PlaybackSettings {
        device: "wasapi/hdmi".into(),
        display_resample: true,
        ..Default::default()
    };
    let party = Situation {
        solo: false,
        ..ALONE
    };
    assert_eq!(value(&settings, ALONE, "video-sync"), "display-resample");
    assert_eq!(value(&settings, party, "video-sync"), "audio");
    let receiver = with_passthrough(&settings, true);
    assert_eq!(value(&receiver, ALONE, "video-sync"), "audio");
}

#[test]
fn a_monitor_profile_is_never_used_with_hdr() {
    let profile = |video, hdr| {
        let settings = PlaybackSettings {
            video,
            icc_profile_auto: true,
            ..Default::default()
        };
        value(&settings, Situation { hdr, ..ALONE }, "icc-profile-auto") == "yes"
    };
    assert_eq!(profile(Video::Auto, Some(false)), cfg!(windows));
    assert_eq!(profile(Video::Sdr, Some(false)), cfg!(windows));
    for (video, hdr) in [
        (Video::Auto, Some(true)),
        (Video::Auto, None),
        (Video::Sdr, Some(true)),
        (Video::Sdr, None),
        (Video::Hdr, Some(false)),
        (Video::Hdr, Some(true)),
    ] {
        assert!(!profile(video, hdr), "{video:?} {hdr:?}");
    }
}

#[test]
fn turning_windows_hdr_on_or_off_mid_film_moves_the_monitor_profile() {
    let at = |hdr| Situation { hdr, ..ALONE };
    for video in [Video::Auto, Video::Sdr] {
        let settings = PlaybackSettings {
            video,
            icc_profile_auto: true,
            ..Default::default()
        };
        // Windows alone has the property; the rule itself is checked everywhere.
        for (was, now, used) in [
            (Some(false), Some(true), false),
            (Some(true), Some(false), true),
            (Some(false), None, false),
        ] {
            assert_eq!(monitor_profile(&settings, at(now)), used, "{video:?}");
            assert_eq!(outdated(&settings, at(was), at(now)), cfg!(windows));
            let mut applied = Applied::default();
            applied.changes(&properties(&settings, true, at(was)));
            let changes = applied.changes(&properties(&settings, true, at(now)));
            let expected = [("icc-profile-auto", if used { "yes" } else { "no" }.into())];
            assert_eq!(changes, expected[..usize::from(cfg!(windows))]);
        }
        assert!(!outdated(&settings, at(Some(true)), at(None)));
    }
    let off = PlaybackSettings::default();
    assert!(!outdated(&off, at(Some(false)), at(Some(true))));
}

#[test]
fn a_party_starting_mid_film_takes_the_pace_back_from_the_screen() {
    let settings = PlaybackSettings {
        display_resample: true,
        ..Default::default()
    };
    let party = Situation {
        solo: false,
        ..ALONE
    };
    assert!(outdated(&settings, ALONE, party));
    assert!(!outdated(&PlaybackSettings::default(), ALONE, party));
}

#[test]
fn a_receiver_is_only_interrupted_when_its_sound_changes() {
    let receiver = with_passthrough(
        &PlaybackSettings {
            device: "wasapi/hdmi".into(),
            ..Default::default()
        },
        true,
    );
    let mut applied = Applied::default();
    let first = applied.changes(&map(&receiver));
    assert_eq!(first[0], ("audio-spdif", String::new()));
    assert_eq!(
        first[3],
        ("audio-spdif", "ac3,eac3,truehd,dts,dts-hd".into())
    );
    assert!(applied.changes(&map(&receiver)).is_empty(), "nothing new");

    let mut settings = PlaybackSettings {
        deinterlace: false,
        ..receiver
    };
    assert_eq!(
        applied.changes(&map(&settings)),
        [("deinterlace", "no".into())]
    );
    settings.icc_profile_auto = true;
    let profile = [("icc-profile-auto", "yes".into())];
    assert_eq!(
        applied.changes(&map(&settings)),
        profile[..usize::from(cfg!(windows))]
    );

    // Its codecs, the layout or the device do take it off first.
    let off = ("audio-spdif", String::new());
    settings = with_codec(&settings, "truehd", false);
    let codecs = ("audio-spdif", "ac3,eac3,dts,dts-hd".to_owned());
    assert_eq!(
        applied.changes(&map(&settings)),
        [off.clone(), codecs.clone()]
    );
    settings.channels = Channels::Surround51;
    let layout = ("audio-channels", "5.1".into());
    assert_eq!(
        applied.changes(&map(&settings)),
        [off.clone(), layout, codecs]
    );
    let decoded = with_device(&settings, "wasapi/usb");
    let device = ("audio-device", "wasapi/usb".into());
    assert_eq!(applied.changes(&map(&decoded)), [off, device]);
}

#[test]
fn choosing_a_device_keeps_its_remembered_passthrough() {
    let settings = PlaybackSettings {
        receivers: vec!["wasapi/hdmi".into()],
        ..Default::default()
    };
    assert!(!settings.passthrough());
    assert!(with_device(&settings, "wasapi/hdmi").passthrough());
    assert!(!with_device(&settings, "wasapi/usb").passthrough());
}

#[test]
fn a_vanished_device_falls_back_with_a_notice() {
    let mut settings = PlaybackSettings {
        device: "wasapi/usb".into(),
        ..Default::default()
    };
    assert_eq!(reconcile(&mut settings, &[device("wasapi/usb")]), None);
    let notice = reconcile(&mut settings, &[device("wasapi/hdmi")]);
    assert_eq!(
        notice,
        Some("Audio output disconnected. Using system default with decoded audio.")
    );
    assert_eq!(settings.device, "auto");
    assert_eq!(reconcile(&mut settings, &[]), None);
}

#[test]
fn the_select_lists_the_default_first_and_labels_unnamed_outputs() {
    let devices = select_devices(&[
        device("auto"),
        Device {
            name: "wasapi/x".into(),
            label: String::new(),
        },
    ]);
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0].label, "System default");
    assert_eq!(devices[1].label, "Audio output");
}

#[test]
fn stored_settings_round_trip_and_reject_malformed_input() {
    let settings = PlaybackSettings {
        device: "wasapi/hdmi".into(),
        channels: Channels::Surround51,
        video: Video::Sdr,
        receivers: vec!["wasapi/hdmi".into()],
        sound: Sound {
            night: true,
            boost: true,
        },
        receiver_codecs: [("wasapi/hdmi".into(), vec!["ac3".into(), "dts".into()])].into(),
        deinterlace: false,
        icc_profile_auto: true,
        display_resample: true,
    };
    assert_eq!(PlaybackSettings::from_bytes(&settings.to_bytes()), settings);
    for bytes in [
        &b""[..],
        b"{",
        b"[]",
        br#"{"device":"a","channels":"9.1","video":"auto","receivers":[]}"#,
        br#"{"device":"a","channels":"auto","video":"unknown","receivers":[]}"#,
        br#"{"device":"a","channels":"auto","video":"auto","receivers":["auto"]}"#,
        br#"{"device":"a","channels":"auto","video":"auto","receivers":[1]}"#,
        br#"{"device":7,"channels":"auto","video":"auto","receivers":[]}"#,
    ] {
        assert_eq!(
            PlaybackSettings::from_bytes(bytes),
            PlaybackSettings::default()
        );
    }
}

#[test]
fn settings_saved_by_older_versions_keep_everything_and_gain_the_defaults() {
    let old = br#"{"device":"a","channels":"stereo","video":"sdr","receivers":["a"]}"#;
    let settings = PlaybackSettings::from_bytes(old);
    assert_eq!(
        settings,
        PlaybackSettings {
            device: "a".into(),
            channels: Channels::Stereo,
            video: Video::Sdr,
            receivers: vec!["a".into()],
            ..Default::default()
        }
    );
    assert!(settings.deinterlace);
    // A receiver turned on before codecs could be chosen takes them all.
    assert_eq!(map(&settings)[3].1, "ac3,eac3,truehd,dts,dts-hd");
    // An older version reads the same list of receivers back.
    let saved: Value = serde_json::from_slice(&settings.to_bytes()).unwrap();
    assert_eq!(saved["receivers"], json!(["a"]));
}

#[test]
fn codecs_that_make_no_sense_are_as_good_as_none_stored() {
    for codecs in [r#"{"a":[]}"#, r#"{"a":["flac"]}"#, r#"{"a":"ac3"}"#, "7"] {
        let bytes = format!(
            r#"{{"device":"a","channels":"auto","video":"auto","receivers":["a"],"receiverCodecs":{codecs}}}"#
        );
        let settings = PlaybackSettings::from_bytes(bytes.as_bytes());
        assert!(settings.receiver_takes("truehd"), "{codecs}");
    }
}

#[test]
fn the_colorspace_hint_is_only_set_for_a_renderer_that_takes_it() {
    let sdr = PlaybackSettings {
        video: Video::Sdr,
        ..Default::default()
    };
    let with = properties(&sdr, true, ALONE);
    let without = properties(&sdr, false, ALONE);
    assert!(with.contains(&("target-colorspace-hint", "no".into())));
    assert!(
        !without
            .iter()
            .any(|(name, _)| *name == "target-colorspace-hint")
    );
    assert_eq!(with.len(), without.len() + 2);
    assert!(without.contains(&("target-prim", "bt.709".into())));
}

#[test]
fn native_hdr_requests_signalling_without_forcing_sdr_movies_to_pq() {
    let settings = PlaybackSettings {
        video: Video::Hdr,
        ..Default::default()
    };
    assert_eq!(PlaybackSettings::from_bytes(&settings.to_bytes()), settings);
    let props = properties(&settings, true, ALONE);
    assert_eq!(props[4], ("target-colorspace-hint", "yes".into()));
    assert_eq!(
        props[7],
        (
            "target-colorspace-hint-mode",
            if cfg!(target_os = "macos") {
                "source-dynamic"
            } else {
                "source"
            }
            .into()
        )
    );
    assert_eq!(props[5], ("target-prim", "auto".into()));
    assert_eq!(props[6], ("target-trc", "auto".into()));
}
