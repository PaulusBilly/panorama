use super::*;
use crate::playback::model::PlaybackModel;
use crate::playback::model::{PlaybackError, Track};
use panorama_core::addons::{AddonKey, FailureKind};

fn stream(value: serde_json::Value, name: &str, title: &str) -> StreamSource {
    StreamSource {
        stream: serde_json::from_value(value).expect("fixture stream"),
        name: Some(name.into()),
        title: Some(title.into()),
        description: None,
    }
}

fn group(name: &str, state: StreamState) -> StreamGroup {
    StreamGroup {
        addon: serde_json::from_value::<AddonKey>(format!("{name}#0").into()).expect("fixture key"),
        name: name.into(),
        embedded: false,
        state,
    }
}

fn fixture() -> Vec<StreamGroup> {
    vec![
        group(
            "Sourcebox",
            StreamState::Ready(vec![
                stream(
                    serde_json::json!({"url": "https://media.invalid/a.mp4"}),
                    "Sourcebox 2160p",
                    "2160p DDP5.1",
                ),
                stream(
                    serde_json::json!({"infoHash": "dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c"}),
                    "Sourcebox 720p",
                    "720p",
                ),
                stream(
                    serde_json::json!({"ytId": "video"}),
                    "Trailer",
                    "YouTube only",
                ),
            ]),
        ),
        group("Quiet", StreamState::Empty),
        group("Broken", StreamState::Failed(FailureKind::Offline)),
    ]
}

#[test]
fn sources_group_by_addon_in_account_order() {
    let content = sources(&fixture(), SourceRef::default());
    let labels: Vec<_> = content
        .sections
        .iter()
        .map(|section| section.label.as_deref())
        .collect();
    assert_eq!(labels, [Some("Sourcebox"), Some("Quiet"), Some("Broken")]);
    assert_eq!(content.sections[0].rows.len(), 3);
    assert_eq!(content.empty, None);
    assert_eq!(
        content.sections[1].note,
        Some(Note {
            text: "No sources from this addon.".into(),
            danger: false
        })
    );
    assert_eq!(
        content.sections[2].note,
        Some(Note {
            text: "Sources could not be loaded.".into(),
            danger: true
        })
    );
}

#[test]
fn a_description_repeating_the_label_is_dropped() {
    let groups = vec![group(
        "Addon",
        StreamState::Ready(vec![stream(
            serde_json::json!({"url": "https://media.invalid/a.mp4"}),
            "Same 1080p",
            "Same 1080p",
        )]),
    )];
    let content = sources(&groups, SourceRef::default());
    assert_eq!(content.sections[0].rows[0].description, None);
    let content = sources(&fixture(), SourceRef::default());
    assert_eq!(
        content.sections[0].rows[0].description.as_deref(),
        Some("2160p DDP5.1")
    );
}

#[test]
fn tags_come_from_the_existing_quality_parser() {
    let content = sources(&fixture(), SourceRef::default());
    assert_eq!(content.sections[0].rows[0].tags, ["4K", "5.1"]);
    assert_eq!(content.sections[0].rows[1].tags, ["Torrent", "HD"]);
    assert!(content.sections[0].rows[2].tags.is_empty());
}

#[test]
fn torrent_rows_are_tagged_first_and_carry_the_seeders_count() {
    let hash = "dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c";
    let groups = vec![group(
        "Addon",
        StreamState::Ready(vec![
            stream(
                serde_json::json!({"infoHash": hash}),
                "Sourcebox 4K",
                "Movie 2160p
👤 42 💾 9 GB",
            ),
            stream(
                serde_json::json!({"infoHash": hash}),
                "Sourcebox",
                "Movie
Seeders: 1",
            ),
            stream(
                serde_json::json!({"infoHash": hash}),
                "Sourcebox",
                "Movie 1080p",
            ),
            stream(
                serde_json::json!({"url": "https://media.invalid/a.mp4"}),
                "Direct",
                "Movie 👤 99",
            ),
        ]),
    )];
    let rows = &sources(&groups, SourceRef::default()).sections[0].rows;
    assert_eq!(rows[0].tags, ["Torrent", "4K"]);
    assert_eq!(
        rows[0].description.as_deref(),
        Some(
            "Movie 2160p
💾 9 GB · 42 seeders"
        )
    );
    assert_eq!(rows[1].description.as_deref(), Some("Movie · 1 seeder"));
    assert_eq!(rows[2].tags, ["Torrent", "HD"]);
    assert_eq!(rows[2].description.as_deref(), Some("Movie 1080p"));
    // Only torrents get the tag or the count.
    assert!(rows[3].tags.is_empty());
    assert_eq!(rows[3].description.as_deref(), Some("Movie 👤 99"));
}

#[test]
fn unplayable_rows_are_disabled_unless_current() {
    let groups = fixture();
    let content = sources(&groups, SourceRef::default());
    let rows = &content.sections[0].rows;
    assert!(!rows[0].disabled && rows[0].selected);
    assert!(!rows[1].disabled && !rows[1].selected);
    assert!(rows[2].disabled);
    assert_eq!(
        rows[2].description.as_deref(),
        Some("A YouTube video Panorama can’t play")
    );
    assert_eq!(content.enabled(), [true, true, false]);
    assert_eq!(content.selected(), Some(0));
    let current = sources(
        &groups,
        SourceRef {
            group: 0,
            stream: 2,
        },
    );
    assert!(!current.sections[0].rows[2].disabled);
    assert_eq!(current.enabled(), [true, true, true]);
}

#[test]
fn scroll_items_interleave_labels_rows_and_notes_in_display_order() {
    let content = sources(&fixture(), SourceRef::default());
    assert_eq!(
        content.items(),
        [
            Item::Label(0),
            Item::Row(0),
            Item::Row(1),
            Item::Row(2),
            Item::Label(1),
            Item::Note(1),
            Item::Label(2),
            Item::Note(2),
        ]
    );
    assert_eq!(sources(&[], SourceRef::default()).items(), [Item::Empty]);
}

#[test]
fn no_groups_reads_as_no_sources() {
    let content = sources(&[], SourceRef::default());
    assert_eq!(content.empty, Some("No sources available."));
    assert_eq!(content.rows().count(), 0);
}

#[test]
fn subtitle_rows_follow_the_view_and_explain_empty_columns() {
    use subtitles::{Choice, Lang, State};
    let track = |id: i64, lang: &str, label: &str, selected: bool| Track {
        id,
        label: label.into(),
        description: None,
        lang: Some(lang.into()),
        codec: Some("subrip".into()),
        selected,
        external: false,
        source: None,
    };
    let mut tracks = vec![
        track(1, "eng", "English", false),
        track(2, "ind", "Indonesian", false),
    ];
    let off = subtitles(&State::default().view(&tracks), false);
    assert_eq!(off.title, "Subtitles");
    assert_eq!(off.sections[0].rows.len(), 3);
    assert!(off.sections[0].rows[0].selected, "Off is highlighted");
    assert_eq!(
        off.sections[1].note.as_ref().map(|note| note.text.as_str()),
        Some("Subtitles are off.")
    );
    tracks[1].selected = true;
    let on = subtitles(&State::default().view(&tracks), false);
    assert_eq!(
        on.sections[0].rows[2].key,
        RowKey::Language(Choice::Lang(Lang::ID))
    );
    assert!(on.sections[0].rows[2].selected);
    assert_eq!(on.sections[1].rows.len(), 1);
    assert_eq!(on.sections[1].rows[0].key, RowKey::Subtitle(2));
    assert!(on.sections[1].rows[0].selected);
    assert_eq!(on.sections[1].note, None);
    // The flat row order is languages, then tracks (keyboard rows share it).
    assert_eq!(on.selected(), Some(2));
    let none = subtitles(&State::default().view(&[]), false);
    assert_eq!(none.sections[0].rows.len(), 1);
    let mut chosen = State::default();
    chosen.choose(Choice::Lang(Lang::EN), &[track(9, "fra", "French", false)]);
    let empty = subtitles(&chosen.view(&[track(9, "fra", "French", false)]), false);
    assert_eq!(
        empty.sections[1]
            .note
            .as_ref()
            .map(|note| note.text.as_str()),
        Some("Loading subtitles\u{2026}")
    );
    chosen.stop_awaiting();
    let empty = subtitles(&chosen.view(&[]), false);
    assert_eq!(
        empty.sections[1]
            .note
            .as_ref()
            .map(|note| note.text.as_str()),
        Some("No subtitles")
    );
    // Following the host: every row shows the host's pick but takes no input, and says why.
    let locked = subtitles(&State::default().view(&tracks), true);
    assert!(locked.rows().all(|row| row.disabled));
    assert!(locked.enabled().iter().all(|on| !on));
    assert_eq!(locked.selected(), Some(2), "the host's pick still shows");
    for section in &locked.sections {
        assert_eq!(
            section.note.as_ref().map(|note| note.text.as_str()),
            Some("Following the host's subtitles.")
        );
    }
}

#[test]
fn audio_rows_mirror_the_track_list() {
    let mut model = PlaybackModel::new("Film".into(), SourceRef::default());
    assert_eq!(
        audio(&model.audio, model.status).empty,
        Some("No audio tracks")
    );
    model.audio = vec![
        Track {
            id: 3,
            label: "French".into(),
            description: Some("ac3".into()),
            lang: None,
            codec: None,
            selected: false,
            external: false,
            source: None,
        },
        Track {
            id: 7,
            label: "English".into(),
            description: None,
            lang: None,
            codec: None,
            selected: true,
            external: false,
            source: None,
        },
    ];
    let content = audio(&model.audio, model.status);
    assert_eq!(content.empty, None);
    assert_eq!(content.selected(), Some(1));
    assert_eq!(content.row(0).map(|row| row.key), Some(RowKey::Audio(3)));
    assert_eq!(content.error, None);
    model.status = Status::Error(PlaybackError::Decode);
    assert_eq!(
        audio(&model.audio, model.status).error.as_deref(),
        Some(PlaybackError::Decode.message())
    );
}

#[test]
fn addons_with_sources_lead_and_failures_sink_to_the_bottom() {
    let ready = |name| {
        group(
            name,
            StreamState::Ready(vec![stream(
                serde_json::json!({"url": "https://media.invalid/a.mp4"}),
                "1080p",
                "1080p",
            )]),
        )
    };
    let groups = vec![
        group("Local Files", StreamState::Failed(FailureKind::Offline)),
        group("Quiet", StreamState::Empty),
        ready("AIOStreams"),
        ready("Sourcebox"),
    ];
    let content = sources(&groups, SourceRef::default());
    let labels: Vec<_> = content
        .sections
        .iter()
        .map(|section| section.label.as_deref().unwrap_or(""))
        .collect();
    assert_eq!(labels, ["AIOStreams", "Sourcebox", "Quiet", "Local Files"]);
    // Rows keep their addon's real position, so picking one plays the right source.
    assert_eq!(
        content.sections[0].rows[0].key,
        RowKey::Source(SourceRef {
            group: 2,
            stream: 0
        })
    );
}

#[test]
fn source_labels_lose_column_padding_but_keep_emoji_sequences() {
    // SELection's real name: joiners and runs of spaces that align columns in Stremio.
    assert_eq!(
        tidy_label(
            "1080P\u{200D}\u{200D}    \u{200D}\u{200D}\u{200D}⚡  〈Remux〉\u{200D} \u{200D}   ★★★★★"
        ),
        "1080P ⚡ 〈Remux〉 ★★★★★"
    );
    assert_eq!(
        tidy_label("〈Web\u{200D}-\u{200D}dl〉"),
        "〈Web\u{200D}-\u{200D}dl〉"
    );
    assert_eq!(
        tidy_label("👨\u{200D}👩\u{200D}👧 Family"),
        "👨\u{200D}👩\u{200D}👧 Family"
    );
    assert_eq!(tidy_label(" \u{200B}\u{FEFF} "), "");
}

fn guest_page(confirm: Option<SourceRef>) -> (Vec<StreamGroup>, Guest) {
    let mut groups = crate::fixtures::player_groups();
    groups.extend(crate::fixtures::party_group());
    let host = (&crate::fixtures::party_release(true)).into();
    (groups, Guest { host, confirm })
}

#[test]
fn a_guests_sources_lead_with_the_hosts_file_and_rule_out_another_cut() {
    let (groups, guest) = guest_page(None);
    let page = guest_sources(&groups, NOTHING_PLAYS, &guest);
    let labels: Vec<_> = page
        .sections
        .iter()
        .filter_map(|section| section.label.as_deref())
        .collect();
    assert_eq!(
        labels,
        [
            "Host\u{2019}s copy",
            "Likely the same cut",
            "Cut not confirmed",
            "Different cut",
            "Quiet Addon",
            "Broken Addon",
        ]
    );
    let reasons = |section: usize| -> Vec<_> {
        page.sections[section]
            .rows
            .iter()
            .filter_map(|row| row.reason.as_deref())
            .collect()
    };
    assert_eq!(reasons(0), ["Same file as the host"]);
    assert_eq!(reasons(1), ["Both Theatrical"]);
    assert_eq!(reasons(3), ["The host has Theatrical, this is Extended"]);
    assert_eq!(page.sections[1].rows[0].tags, ["720p"]);
    let description = page.sections[1].rows[0].description.as_deref();
    assert!(description.is_some_and(|text| text.starts_with("Cut Streams · ")));
    for (section, disabled) in [(0, false), (1, false), (2, false), (3, true)] {
        let rows = &page.sections[section].rows;
        assert!(rows.iter().all(|row| row.disabled == disabled), "{section}");
    }
}

#[test]
fn an_addon_that_only_reports_a_problem_shows_its_message() {
    let (mut groups, guest) = guest_page(None);
    let mut row = groups[0].clone();
    let StreamState::Ready(streams) = &mut row.state else {
        panic!("fixture streams");
    };
    streams.truncate(1);
    streams[0].stream = serde_json::from_value(serde_json::json!({
        "externalUrl": "https://github.com/Viren070/AIOStreams",
    }))
    .unwrap();
    streams[0].name = Some("[❌] AIOStreams".into());
    streams[0].description = Some("Invalid TorBox API key".into());
    row.name = "AIOStreams".into();
    groups.push(row);
    for page in [
        sources(&groups, NOTHING_PLAYS),
        guest_sources(&groups, NOTHING_PLAYS, &guest),
    ] {
        let named = |section: &&Section| section.label.as_deref() == Some("AIOStreams");
        let section = page.sections.iter().find(named).unwrap();
        assert!(section.rows.is_empty());
        assert_eq!(
            section.note,
            Some(Note {
                text: "Invalid TorBox API key.".into(),
                danger: true
            })
        );
        let unplayable =
            |row: &Row| (row.description.as_deref()).is_some_and(|text| text.contains("web page"));
        assert!(!page.rows().any(unplayable));
    }
}

#[test]
fn an_ordinary_web_link_stays_in_the_list() {
    let link = stream(
        serde_json::json!({"externalUrl": "https://www.netflix.com/title/1"}),
        "Netflix",
        "Watch on Netflix",
    );
    let (mut groups, guest) = guest_page(None);
    groups.push(group("Streaming Catalogs", StreamState::Ready(vec![link])));
    let at = SourceRef {
        group: groups.len() - 1,
        stream: 0,
    };
    for page in [
        sources(&groups, NOTHING_PLAYS),
        guest_sources(&groups, NOTHING_PLAYS, &guest),
    ] {
        let row = page.rows().find(|row| row.key == RowKey::Source(at));
        assert!(row.is_some_and(|row| row.disabled && row.label == "Netflix"));
        let named = |section: &Section| section.label.as_deref() == Some("Streaming Catalogs");
        assert!(!page.sections.iter().any(|s| named(s) && s.note.is_some()));
    }
}

#[test]
fn a_guest_without_the_hosts_file_is_told_so_first() {
    let (mut groups, guest) = guest_page(None);
    groups.remove(0);
    let page = guest_sources(&groups, NOTHING_PLAYS, &guest);
    assert_eq!(
        page.sections[0]
            .note
            .as_ref()
            .map(|note| note.text.as_str()),
        Some("Couldn\u{2019}t confirm any of your copies as the host\u{2019}s 1080p file.")
    );
}

#[test]
fn a_copy_that_is_likely_the_hosts_file_is_not_contradicted() {
    let (groups, mut guest) = guest_page(None);
    let StreamState::Ready(streams) = &groups[0].state else {
        panic!("the fixture lists sources");
    };
    let mut release = panorama_core::party::PartyRelease::of(&groups[0], &streams[0]);
    release.torrent = None;
    guest.host = (&release).into();
    let page = guest_sources(&groups, NOTHING_PLAYS, &guest);
    assert_ne!(
        page.sections[0].label.as_deref(),
        Some("Host\u{2019}s copy")
    );
    assert!(page.sections[0].rows.iter().any(|row| {
        row.reason
            .as_deref()
            .is_some_and(|text| text.starts_with("Same"))
    }));
}

#[test]
fn the_copy_being_asked_about_shows_its_question() {
    let asked = SourceRef {
        group: 3,
        stream: 0,
    };
    let (groups, guest) = guest_page(Some(asked));
    let page = guest_sources(&groups, NOTHING_PLAYS, &guest);
    let asking: Vec<_> = page.rows().filter(|row| row.confirm).collect();
    assert_eq!(asking.len(), 1);
    assert_eq!(asking[0].key, RowKey::Source(asked));
}

#[test]
fn the_keyboard_reaches_each_of_many_languages_and_wraps_round() {
    use super::super::panel::{initial_row, next_row};
    use subtitles::{Choice, Lang, State};
    let tracks: Vec<_> = Lang::common()
        .enumerate()
        .map(|(index, lang)| Track {
            id: index as i64 + 1,
            label: "OpenSubtitles".into(),
            description: None,
            lang: Some(lang.code().into()),
            codec: Some("subrip".into()),
            selected: lang == Lang::EN,
            external: true,
            source: None,
        })
        .collect();
    let content = subtitles(&State::default().view(&tracks), false);
    let languages = content.sections[0].rows.len();
    assert_eq!(languages, tracks.len() + 1);
    // The open tab's rows alone, as the player hands them over.
    let reachable: Vec<bool> = (0..content.enabled().len())
        .map(|row| row < languages)
        .collect();
    assert_eq!(initial_row(content.selected(), &reachable), Some(1));
    let mut row = initial_row(Some(0), &reachable);
    for expected in 0..languages {
        assert_eq!(row, Some(expected));
        let key = content.row(expected).unwrap().key;
        assert_eq!(expected == 0, key == RowKey::Language(Choice::Off));
        row = next_row(row, 1, &reachable);
    }
    assert_eq!(row, Some(0), "never into the tracks");
}
