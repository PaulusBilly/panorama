use super::*;

fn track(id: i64, lang: Option<&str>, label: &str, codec: &str, selected: bool) -> Track {
    Track {
        id,
        label: label.into(),
        description: Some(codec.into()),
        lang: lang.map(str::to_owned),
        codec: Some(codec.into()),
        selected,
        external: false,
        source: None,
    }
}

fn tracks() -> Vec<Track> {
    vec![
        track(1, Some("eng"), "English", "subrip", false),
        track(2, Some("eng"), "English SDH", "subrip", false),
        track(3, Some("ind"), "Indonesian", "subrip", false),
        track(4, Some("fra"), "French", "subrip", false),
        track(5, Some("en"), "English", "hdmv_pgs_subtitle", false),
    ]
}

fn select(tracks: &mut [Track], id: Option<i64>) {
    for track in tracks {
        track.selected = Some(track.id) == id;
    }
}

#[test]
fn language_ids_follow_the_runtime_port() {
    assert_eq!(language_id(Some("eng"), None), Some(Lang::En));
    assert_eq!(language_id(Some("EN-us"), None), Some(Lang::En));
    assert_eq!(language_id(Some("pt_BR"), None), None);
    assert_eq!(language_id(Some("ind"), None), Some(Lang::Id));
    assert_eq!(language_id(None, Some("Bahasa Indonesia")), Some(Lang::Id));
    assert_eq!(language_id(None, Some("Indonesian SDH")), Some(Lang::Id));
    assert_eq!(language_id(None, Some("English (CC)")), Some(Lang::En));
    assert_eq!(language_id(None, Some("Englishman")), None);
    assert_eq!(language_id(Some("fra"), Some("French")), None);
    assert_eq!(language_id(None, None), None);
}

#[test]
fn only_offered_languages_present_among_the_tracks_are_listed() {
    let state = State::default();
    let view = state.view(&tracks());
    assert_eq!(
        view.languages,
        [Choice::Off, Choice::Lang(Lang::En), Choice::Lang(Lang::Id)]
    );
    assert_eq!(view.active, Choice::Off);
    assert!(view.tracks.is_empty());
    let french_only = vec![track(4, Some("fra"), "French", "subrip", false)];
    assert_eq!(state.view(&french_only).languages, [Choice::Off]);
    assert_eq!(state.view(&[]).languages, [Choice::Off]);
}

#[test]
fn track_rows_number_repeats_and_describe_only_what_differs() {
    let mut list = tracks();
    select(&mut list, Some(2));
    let view = State::default().view(&list);
    assert_eq!(view.active, Choice::Lang(Lang::En));
    let rows: Vec<_> = view
        .tracks
        .iter()
        .map(|row| {
            (
                row.id,
                row.label.as_str(),
                row.description.as_deref(),
                row.selected,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (1, "Embedded 1 \u{b7} subrip", None, false),
            (2, "Embedded 2 \u{b7} subrip", Some("English SDH"), true),
            (5, "Embedded 5 \u{b7} hdmv_pgs_subtitle", None, false),
        ]
    );
    // Repeated source labels (two tracks with the same codec index text) are numbered.
    assert_eq!(source_label(0, None), "Embedded 1");
}

#[test]
fn repeated_labels_get_a_number() {
    let labels = ["Addon", "Other", "Addon", "Addon"]
        .map(String::from)
        .to_vec();
    assert_eq!(
        number_repeats(labels),
        [
            "Addon \u{b7} 1",
            "Other",
            "Addon \u{b7} 2",
            "Addon \u{b7} 3"
        ]
    );
    assert_eq!(number_repeats(vec![]), Vec::<String>::new());
    assert_eq!(source_label(0, None), "Embedded 1");
}

#[test]
fn off_sends_none_and_a_language_picks_its_first_track() {
    let mut list = tracks();
    let mut state = State::default();
    assert_eq!(state.choose(Choice::Lang(Lang::Id), &list), Some(Some(3)));
    select(&mut list, Some(3));
    assert_eq!(state.view(&list).active, Choice::Lang(Lang::Id));
    assert_eq!(state.choose(Choice::Off, &list), Some(None));
    select(&mut list, None);
    let view = state.view(&list);
    assert_eq!(view.active, Choice::Off);
    assert!(view.tracks.is_empty());
}

#[test]
fn choosing_the_language_already_playing_changes_nothing() {
    let mut list = tracks();
    select(&mut list, Some(1));
    let mut state = State::default();
    assert_eq!(state.choose(Choice::Lang(Lang::En), &list), None);
    assert_eq!(state.view(&list).active, Choice::Lang(Lang::En));
}

#[test]
fn the_last_track_of_each_language_is_remembered_for_the_session() {
    let mut list = tracks();
    let mut state = State::default();
    select(&mut list, Some(1));
    // The user picks the second English track, then moves to Indonesian and back.
    state.choose_track(2, &list);
    select(&mut list, Some(2));
    assert_eq!(state.choose(Choice::Lang(Lang::Id), &list), Some(Some(3)));
    select(&mut list, Some(3));
    assert_eq!(
        state.choose(Choice::Lang(Lang::En), &list),
        Some(Some(2)),
        "English returns to the remembered SDH track"
    );
    select(&mut list, Some(2));
    // Off, then English again: the remembered track, not the first.
    assert_eq!(state.choose(Choice::Off, &list), Some(None));
    select(&mut list, None);
    assert_eq!(state.choose(Choice::Lang(Lang::En), &list), Some(Some(2)));
    state.reset();
    assert_eq!(state.choose(Choice::Lang(Lang::En), &list), Some(Some(1)));
}

#[test]
fn a_language_without_tracks_selects_nothing() {
    let list = vec![track(4, Some("fra"), "French", "subrip", false)];
    let mut state = State::default();
    assert_eq!(state.choose(Choice::Lang(Lang::Id), &list), None);
    assert_eq!(state.view(&list).active, Choice::Lang(Lang::Id));
    assert!(state.view(&list).tracks.is_empty());
}

#[test]
fn addon_files_are_named_after_their_addon_beside_built_in_tracks() {
    let addon = |id, lang| Track {
        external: true,
        ..track(id, Some(lang), "OpenSubtitles", "subrip", false)
    };
    let mut tracks = vec![
        track(1, Some("eng"), "English", "subrip", true),
        addon(8, "eng"),
        addon(9, "eng"),
        addon(10, "ind"),
    ];
    let view = State::default().view(&tracks);
    assert_eq!(
        view.tracks
            .iter()
            .map(|row| (row.label.as_str(), row.description.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("Embedded 1 \u{b7} subrip", None),
            ("OpenSubtitles \u{b7} 1", None),
            ("OpenSubtitles \u{b7} 2", None),
        ]
    );
    // An addon's language is offered even when the video has no track in it.
    select(&mut tracks, None);
    assert_eq!(
        State::default().view(&tracks).languages,
        [Choice::Off, Choice::Lang(Lang::En), Choice::Lang(Lang::Id)]
    );
}

#[test]
fn the_remembered_language_turns_on_once_until_the_viewer_chooses() {
    let mut tracks = vec![track(1, Some("fra"), "French", "subrip", false)];
    let mut state = State::default();
    // Not there yet: an addon's files arrive after the built-in tracks.
    assert_eq!(state.restore(Lang::En, None, None, &tracks), None);
    tracks.push(track(8, Some("eng"), "OpenSubtitles", "subrip", false));
    assert_eq!(state.restore(Lang::En, None, None, &tracks), Some(8));
    select(&mut tracks, Some(8));
    // Later track lists leave the selection and any choice alone.
    assert_eq!(state.restore(Lang::En, None, None, &tracks), None);
    let mut chose_off = State::default();
    chose_off.choose(Choice::Off, &tracks);
    select(&mut tracks, None);
    assert_eq!(chose_off.restore(Lang::En, None, None, &tracks), None);
}

#[test]
fn the_remembered_source_wins_when_it_arrives_unless_the_viewer_chose() {
    let addon = |id, name: &str| Track {
        external: true,
        ..track(id, Some("eng"), name, "subrip", false)
    };
    let community = Source::Addon("OpenSubtitles".into());
    let mut tracks = vec![track(1, Some("eng"), "English", "subrip", false)];
    let mut state = State::default();
    // The built-in track plays while the addon's files load.
    assert_eq!(
        state.restore(Lang::En, None, Some(&community), &tracks),
        Some(1)
    );
    select(&mut tracks, Some(1));
    tracks.push(addon(8, "AIOSubtitles"));
    assert_eq!(
        state.restore(Lang::En, None, Some(&community), &tracks),
        None
    );
    tracks.push(addon(9, "OpenSubtitles"));
    assert_eq!(
        state.restore(Lang::En, None, Some(&community), &tracks),
        Some(9)
    );
    select(&mut tracks, Some(9));
    assert_eq!(
        state.restore(Lang::En, None, Some(&community), &tracks),
        None
    );

    // A pick in the panel ends the automatic switching for this film.
    let mut tracks = vec![track(1, Some("eng"), "English", "subrip", false)];
    let mut state = State::default();
    assert_eq!(
        state.restore(Lang::En, None, Some(&community), &tracks),
        Some(1)
    );
    select(&mut tracks, Some(1));
    state.choose_track(1, &tracks);
    tracks.push(addon(9, "OpenSubtitles"));
    assert_eq!(
        state.restore(Lang::En, None, Some(&community), &tracks),
        None
    );

    // Embedded is a source too.
    let tracks = vec![
        addon(8, "OpenSubtitles"),
        track(2, Some("eng"), "English", "subrip", false),
    ];
    assert_eq!(
        State::default().restore(Lang::En, None, Some(&Source::Embedded), &tracks),
        Some(2)
    );
    assert_eq!(Source::of(&tracks[0]), community);
    assert_eq!(Source::parse(&community.key()), Some(community));
    assert_eq!(
        Source::parse(&Source::Embedded.key()),
        Some(Source::Embedded)
    );
}

#[test]
fn a_pick_mpv_has_not_applied_yet_is_shown_and_not_asked_for_again() {
    // Files keep arriving while mpv works through its queue; each track list still shows
    // nothing selected until it reaches the pick.
    let mut tracks = vec![track(1, Some("eng"), "OpenSubtitles", "subrip", false)];
    let mut state = State::default();
    assert!(!state.showing(&tracks));
    assert_eq!(state.restore(Lang::En, None, None, &tracks), Some(1));
    assert!(state.showing(&tracks));
    tracks.push(track(2, Some("eng"), "OpenSubtitles", "subrip", false));
    assert_eq!(state.restore(Lang::En, None, None, &tracks), None);
    state.choose(Choice::Off, &tracks);
    select(&mut tracks, Some(1));
    assert!(!state.showing(&tracks));
}

#[test]
fn addon_files_keep_the_panel_languages_with_the_auto_pick_first() {
    let file = |lang: &str, addon: &str| SubtitleSource {
        url: url::Url::parse("https://subs.example/a.srt").unwrap(),
        lang: lang.into(),
        addon: addon.into(),
    };
    let files = vec![
        file("pob", "OpenSubtitles"),
        file("ind", "OpenSubtitles"),
        file("eng", "AIOSubtitles"),
        file("tur", "AIOSubtitles"),
        file("eng", "OpenSubtitles"),
    ];
    let order = |lang, source: Option<&Source>| {
        order_files(files.clone(), lang, source)
            .into_iter()
            .map(|file| format!("{} {}", file.lang, file.addon))
            .collect::<Vec<_>>()
    };
    let community = Source::Addon("OpenSubtitles".into());
    assert_eq!(
        order(Some(Lang::En), Some(&community)),
        ["eng OpenSubtitles", "eng AIOSubtitles", "ind OpenSubtitles"]
    );
    assert_eq!(
        order(Some(Lang::Id), None),
        ["ind OpenSubtitles", "eng AIOSubtitles", "eng OpenSubtitles"]
    );
    assert_eq!(order(None, None).len(), 3);
}

#[test]
fn secondary_is_a_fallback_until_the_primary_arrives_or_the_viewer_chooses() {
    let mut tracks = vec![track(3, Some("ind"), "Indonesian", "subrip", false)];
    let restore =
        |state: &mut State, tracks: &[Track]| state.restore(Lang::En, Some(Lang::Id), None, tracks);
    let mut auto = State::default();
    assert_eq!(restore(&mut auto, &tracks), Some(3));
    select(&mut tracks, Some(3));
    let mut manual = auto.clone();
    manual.choose_track(3, &tracks);
    tracks.push(track(4, Some("eng"), "English", "subrip", false));
    assert_eq!(restore(&mut auto, &tracks), Some(4));
    assert_eq!(restore(&mut auto, &tracks), None);
    assert_eq!(restore(&mut manual, &tracks), None);
}

#[test]
fn filtering_keeps_off_and_never_hides_the_host_track() {
    let mut prefs = SubtitlePreferences {
        language: Some(Lang::Id),
        preferred_only: true,
        ..Default::default()
    };
    let mut tracks = tracks();
    let languages = |prefs: &SubtitlePreferences, tracks: &[Track]| {
        State::default()
            .view(tracks)
            .for_preferences(prefs)
            .languages
    };
    assert_eq!(
        languages(&prefs, &tracks),
        [Choice::Off, Choice::Lang(Lang::Id)]
    );
    prefs.secondary_language = Some(Lang::En);
    assert_eq!(languages(&prefs, &tracks).len(), 3);
    prefs.secondary_language = None;
    select(&mut tracks, Some(1));
    assert_eq!(languages(&prefs, &tracks).len(), 3);
    select(&mut tracks, None);
    prefs.language = None;
    assert_eq!(languages(&prefs, &tracks).len(), 3);
}

#[test]
fn timing_is_offered_only_for_an_addons_text_when_the_film_has_its_own() {
    let mut tracks = tracks();
    tracks.push(Track {
        external: true,
        ..track(9, Some("ind"), "OpenSubtitles", "subrip", false)
    });
    assert_eq!(timing_line(&tracks, None, true, 0.0), None, "nothing shows");
    select(&mut tracks, Some(3));
    assert_eq!(
        timing_line(&tracks, None, true, 0.0),
        None,
        "the film's own"
    );
    select(&mut tracks, Some(9));
    let button = |timing| {
        timing_line(&tracks, timing, true, 0.0)
            .unwrap()
            .1
            .map(|(_, does)| does)
    };
    assert_eq!(button(None), Some(TimingAction::Match));
    assert_eq!(button(Some(Timing::Checking)), Some(TimingAction::Undo));
    let moved = Timing::Fixed(Change::Cuts(1));
    assert_eq!(button(Some(moved)), Some(TimingAction::Undo));
    assert_eq!(button(Some(Timing::Right)), None);
    assert_eq!(
        button(Some(Timing::Unfixed(Why::Unread))),
        Some(TimingAction::Match)
    );
    for why in [Why::TooLittle, Why::Unsure, Why::Format, Why::NoReference] {
        assert_eq!(button(Some(Timing::Unfixed(why))), None, "{why:?}");
    }
    let source = |comparable| timing_line(&tracks, None, comparable, 0.0);
    assert_eq!(source(false), None, "can't be read from this source");
    let delayed = timing_line(&tracks, Some(Timing::Right), true, -1.5).unwrap();
    assert_eq!(
        delayed.1.map(|(_, does)| does),
        Some(TimingAction::ResetDelay),
        "right as it came, so the delay puts it off"
    );

    let last = tracks.last_mut().unwrap();
    last.codec = Some("ass".into());
    assert_eq!(
        timing_line(&tracks, None, true, 0.0),
        None,
        "can't be retimed"
    );
    let mut pictures = vec![tracks[4].clone(), tracks[5].clone()];
    pictures[1].codec = Some("subrip".into());
    assert_eq!(
        timing_line(&pictures, None, true, 0.0),
        None,
        "only pictures to go by"
    );
}

#[test]
fn a_correction_says_what_it_did_and_a_refusal_why() {
    let mut tracks = tracks();
    tracks.push(Track {
        external: true,
        ..track(9, Some("ind"), "OpenSubtitles", "subrip", false)
    });
    select(&mut tracks, Some(9));
    let says = |timing| timing_line(&tracks, Some(timing), true, 0.0).unwrap().0;
    let moved = |millis, speed| says(Timing::Fixed(Change::Moved { millis, speed }));
    assert_eq!(moved(-2_400, false), "Moved 2.4 s earlier");
    assert_eq!(moved(1_849, false), "Moved 1.8 s later");
    assert_eq!(moved(-61_960, false), "Moved 62.0 s earlier");
    assert_eq!(
        moved(-2_400, true),
        "Moved 2.4 s earlier \u{b7} speed adjusted"
    );
    assert_eq!(moved(20, true), "Speed adjusted");
    assert_eq!(
        says(Timing::Fixed(Change::Cuts(1))),
        "Adjusted across 1 cut"
    );
    assert_eq!(
        says(Timing::Fixed(Change::Cuts(2))),
        "Adjusted across 2 cuts"
    );
    assert_eq!(
        says(Timing::Unfixed(Why::TooLittle)),
        "Too little dialogue to match reliably."
    );
    assert_eq!(
        says(Timing::Unfixed(Why::Unsure)),
        "No clear match. Try another track."
    );
}

#[test]
fn a_delay_set_by_hand_steps_aside_only_while_a_corrected_track_shows() {
    let mut aside = DelayAside::default();
    assert_eq!(aside.follow(false, -2.0), -2.0, "still being compared");
    assert_eq!(aside.follow(true, -2.0), 0.0, "corrected");
    assert_eq!(aside.follow(true, 0.0), 0.0, "another corrected one");
    assert_eq!(aside.follow(false, 0.0), -2.0, "undone");
    assert_eq!(aside.follow(false, 0.0), 0.0, "only once");

    // The viewer moved on before the correction landed, then came back to it.
    assert_eq!(aside.follow(false, -2.0), -2.0, "another track shows");
    assert_eq!(
        aside.follow(true, -2.0),
        0.0,
        "never on top of the correction"
    );
    assert_eq!(aside.follow(false, 0.0), -2.0, "off to the other one again");

    aside.follow(true, -2.0);
    assert_eq!(aside.follow(true, 0.5), 0.5, "set on the corrected track");
    assert_eq!(aside.follow(false, 0.5), 0.5, "and the latest word");

    aside.follow(true, -2.0);
    assert_eq!(aside.put_back(0.0), -2.0, "another source");
    assert_eq!(aside.put_back(-2.0), -2.0);
}
