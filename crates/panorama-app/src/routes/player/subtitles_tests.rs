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

fn lang(code: &str) -> Lang {
    Lang::parse(code).unwrap()
}

fn listed(view: &View) -> Vec<String> {
    let name = |choice: &Choice| match choice {
        Choice::Off => "Off".to_owned(),
        Choice::Lang(lang) => lang.name().into_owned(),
    };
    view.languages.iter().map(name).collect()
}

#[test]
fn every_language_among_the_tracks_is_listed() {
    let mut state = State::default();
    let view = state.view(&tracks());
    assert_eq!(listed(&view), ["Off", "English", "Indonesian", "French"]);
    assert_eq!(view.active, Choice::Off);
    assert!(view.tracks.is_empty());
    assert_eq!(state.view(&[]).languages, [Choice::Off]);

    // One that doesn't say comes last, and can still be turned on.
    let mut list = vec![
        track(1, None, "Commentary", "subrip", false),
        track(2, Some("tur"), "", "subrip", false),
        track(3, Some("tlh"), "", "subrip", false),
        track(4, Some("ara"), "", "subrip", false),
    ];
    assert_eq!(
        listed(&state.view(&list)),
        ["Off", "Arabic", "TLH", "Turkish", "Unknown"]
    );
    let unknown = Choice::Lang(Lang::UNKNOWN);
    assert_eq!(state.choose(unknown, &list), Some(Some(1)));
    select(&mut list, Some(1));
    assert_eq!(state.view(&list).tracks.len(), 1);
}

#[test]
fn preferred_languages_are_listed_first_and_stay_put_while_the_panel_is_open() {
    let mut list = tracks();
    list.push(track(6, Some("tur"), "", "subrip", false));
    list.push(track(7, Some("ara"), "", "subrip", true));
    let mut state = State::default();
    let prefs = SubtitlePreferences {
        language: Some(lang("tr")),
        secondary_language: Some(lang("fr")),
        ..Default::default()
    };
    state.pin(&prefs, &list);
    let order = [
        "Off",
        "Turkish",
        "French",
        "Arabic",
        "English",
        "Indonesian",
    ];
    assert_eq!(listed(&state.view(&list)), order);
    state.choose(Choice::Lang(Lang::ID), &list);
    select(&mut list, Some(3));
    assert_eq!(listed(&state.view(&list)), order, "a pick moves no row");
    state.pin(
        &SubtitlePreferences {
            language: Some(Lang::ID),
            ..prefs
        },
        &list,
    );
    assert_eq!(listed(&state.view(&list))[1], "Indonesian");
}

#[test]
fn track_rows_number_repeats_and_describe_only_what_differs() {
    let mut list = tracks();
    select(&mut list, Some(2));
    let view = State::default().view(&list);
    assert_eq!(view.active, Choice::Lang(Lang::EN));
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
    assert_eq!(state.choose(Choice::Lang(Lang::ID), &list), Some(Some(3)));
    select(&mut list, Some(3));
    assert_eq!(state.view(&list).active, Choice::Lang(Lang::ID));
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
    assert_eq!(state.choose(Choice::Lang(Lang::EN), &list), None);
    assert_eq!(state.view(&list).active, Choice::Lang(Lang::EN));
}

#[test]
fn the_last_track_of_each_language_is_remembered_for_the_session() {
    let mut list = tracks();
    let mut state = State::default();
    select(&mut list, Some(1));
    // The user picks the second English track, then moves to Indonesian and back.
    state.choose_track(2, &list);
    select(&mut list, Some(2));
    assert_eq!(state.choose(Choice::Lang(Lang::ID), &list), Some(Some(3)));
    select(&mut list, Some(3));
    assert_eq!(
        state.choose(Choice::Lang(Lang::EN), &list),
        Some(Some(2)),
        "English returns to the remembered SDH track"
    );
    select(&mut list, Some(2));
    // Off, then English again: the remembered track, not the first.
    assert_eq!(state.choose(Choice::Off, &list), Some(None));
    select(&mut list, None);
    assert_eq!(state.choose(Choice::Lang(Lang::EN), &list), Some(Some(2)));
    state.reset();
    assert_eq!(state.choose(Choice::Lang(Lang::EN), &list), Some(Some(1)));
}

#[test]
fn a_language_without_tracks_selects_nothing() {
    let list = vec![track(4, Some("fra"), "French", "subrip", false)];
    let mut state = State::default();
    assert_eq!(state.choose(Choice::Lang(Lang::ID), &list), None);
    assert_eq!(state.view(&list).active, Choice::Lang(Lang::ID));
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
        [Choice::Off, Choice::Lang(Lang::EN), Choice::Lang(Lang::ID)]
    );
}

#[test]
fn the_remembered_language_turns_on_once_until_the_viewer_chooses() {
    let mut tracks = vec![track(1, Some("fra"), "French", "subrip", false)];
    let mut state = State::default();
    // Not there yet: an addon's files arrive after the built-in tracks.
    assert_eq!(state.restore(Lang::EN, None, None, &tracks), None);
    tracks.push(track(8, Some("eng"), "OpenSubtitles", "subrip", false));
    assert_eq!(state.restore(Lang::EN, None, None, &tracks), Some(8));
    select(&mut tracks, Some(8));
    // Later track lists leave the selection and any choice alone.
    assert_eq!(state.restore(Lang::EN, None, None, &tracks), None);
    let mut chose_off = State::default();
    chose_off.choose(Choice::Off, &tracks);
    select(&mut tracks, None);
    assert_eq!(chose_off.restore(Lang::EN, None, None, &tracks), None);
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
        state.restore(Lang::EN, None, Some(&community), &tracks),
        Some(1)
    );
    select(&mut tracks, Some(1));
    tracks.push(addon(8, "AIOSubtitles"));
    assert_eq!(
        state.restore(Lang::EN, None, Some(&community), &tracks),
        None
    );
    tracks.push(addon(9, "OpenSubtitles"));
    assert_eq!(
        state.restore(Lang::EN, None, Some(&community), &tracks),
        Some(9)
    );
    select(&mut tracks, Some(9));
    assert_eq!(
        state.restore(Lang::EN, None, Some(&community), &tracks),
        None
    );

    // A pick in the panel ends the automatic switching for this film.
    let mut tracks = vec![track(1, Some("eng"), "English", "subrip", false)];
    let mut state = State::default();
    assert_eq!(
        state.restore(Lang::EN, None, Some(&community), &tracks),
        Some(1)
    );
    select(&mut tracks, Some(1));
    state.choose_track(1, &tracks);
    tracks.push(addon(9, "OpenSubtitles"));
    assert_eq!(
        state.restore(Lang::EN, None, Some(&community), &tracks),
        None
    );

    // Embedded is a source too.
    let tracks = vec![
        addon(8, "OpenSubtitles"),
        track(2, Some("eng"), "English", "subrip", false),
    ];
    assert_eq!(
        State::default().restore(Lang::EN, None, Some(&Source::Embedded), &tracks),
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
    assert_eq!(state.restore(Lang::EN, None, None, &tracks), Some(1));
    assert!(state.showing(&tracks));
    tracks.push(track(2, Some("eng"), "OpenSubtitles", "subrip", false));
    assert_eq!(state.restore(Lang::EN, None, None, &tracks), None);
    state.choose(Choice::Off, &tracks);
    select(&mut tracks, Some(1));
    assert!(!state.showing(&tracks));
}

fn file(lang: &str, addon: &str, name: usize) -> SubtitleSource {
    SubtitleSource {
        url: url::Url::parse(&format!("https://subs.example/{lang}/{name}.srt")).unwrap(),
        lang: lang.into(),
        addon: addon.into(),
    }
}

/// Two files from each of two addons in eleven languages.
fn offered() -> State {
    let mut state = State::default();
    for addon in ["AIOSubtitles", "OpenSubtitles"] {
        let langs = [
            "ara", "bul", "eng", "fra", "ger", "ind", "ita", "jpn", "pob", "tur", "vie",
        ];
        let files = langs.iter().flat_map(|lang| {
            let from = usize::from(addon == "OpenSubtitles") * 2;
            [file(lang, addon, from), file(lang, addon, from + 1)]
        });
        state.offer(files.collect());
    }
    state
}

fn prefers(language: Option<Lang>, secondary_language: Option<Lang>) -> SubtitlePreferences {
    SubtitlePreferences {
        language,
        secondary_language,
        ..Default::default()
    }
}

/// Every file that gets loaded without anyone doing anything more.
fn load(
    state: &mut State,
    prefs: &SubtitlePreferences,
    host: Option<&TrackKey>,
) -> Vec<SubtitleSource> {
    let files: Vec<_> = std::iter::from_fn(|| state.take_due(prefs, host)).collect();
    assert!(!state.has_due(prefs, host));
    files
}

fn langs_of(files: &[SubtitleSource]) -> Vec<&str> {
    files.iter().map(|file| file.lang.as_str()).collect()
}

#[test]
fn only_preferred_languages_load_at_the_start_but_every_one_is_listed() {
    let mut state = offered();
    let mut prefs = prefers(Some(Lang::EN), Some(lang("tr")));
    prefs.source = Some(Source::Addon("OpenSubtitles".into()));
    let files = load(&mut state, &prefs, None);
    assert_eq!(
        langs_of(&files),
        ["eng", "eng", "eng", "eng", "tur", "tur", "tur", "tur"]
    );
    assert_eq!(
        files[0].addon, "OpenSubtitles",
        "the remembered addon's first"
    );
    assert_eq!(files[2].addon, "AIOSubtitles");
    let all = [
        "Off",
        "English",
        "Indonesian",
        "Arabic",
        "Brazilian Portuguese",
        "Bulgarian",
        "French",
        "German",
        "Italian",
        "Japanese",
        "Turkish",
        "Vietnamese",
    ];
    assert_eq!(listed(&state.view(&[])), all);
    // Another source of the same video still has them; another video doesn't.
    state.reset();
    assert_eq!(listed(&state.view(&[])), all);
    state.withdraw();
    assert_eq!(listed(&state.view(&[])), ["Off"]);

    // With subtitles off nothing loads, whatever the fallback.
    let mut off = offered();
    assert!(load(&mut off, &prefers(None, Some(Lang::EN)), None).is_empty());
    assert_eq!(listed(&off.view(&[])), all);
}

#[test]
fn choosing_a_language_that_was_not_loaded_loads_and_shows_it() {
    let mut state = offered();
    let mut prefs = prefers(Some(Lang::EN), None);
    load(&mut state, &prefs, None);
    let addon = |id, lang| Track {
        external: true,
        ..track(id, Some(lang), "AIOSubtitles", "subrip", false)
    };
    let mut tracks = vec![addon(1, "eng")];
    assert_eq!(state.restore(Lang::EN, None, None, &tracks), Some(1));
    select(&mut tracks, Some(1));

    let french = Choice::Lang(lang("fr"));
    assert_eq!(
        state.choose(french, &tracks),
        None,
        "English shows meanwhile"
    );
    prefs.language = Some(lang("fr"));
    let view = state.view(&tracks);
    assert!(view.active == french && view.loading && view.tracks.is_empty());
    assert_eq!(state.arrived(&tracks), None);
    let files = load(&mut state, &prefs, None);
    assert_eq!(langs_of(&files), ["fra"; 4]);

    tracks.push(addon(2, "fra"));
    assert_eq!(state.arrived(&tracks), Some(2));
    select(&mut tracks, Some(2));
    tracks.push(addon(3, "fra"));
    assert_eq!(state.arrived(&tracks), None, "the first one stays");
    let view = state.view(&tracks);
    assert!(!view.loading);
    assert_eq!((view.selected, view.tracks.len()), (Some(2), 2));

    // Turned off, or gone elsewhere, before it came: it doesn't come on by itself.
    for instead in [Choice::Off, Choice::Lang(Lang::EN)] {
        let mut state = offered();
        state.choose(french, &tracks[..1]);
        state.choose(instead, &tracks[..1]);
        assert_eq!(state.arrived(&tracks), None);
    }
    // None of its files could be loaded.
    let mut state = offered();
    state.choose(Choice::Lang(lang("vi")), &tracks);
    state.stop_awaiting();
    assert!(!state.view(&tracks).loading);
}

#[test]
fn an_addon_with_dozens_of_files_for_a_language_has_them_loaded_a_few_at_a_time() {
    let mut state = State::default();
    state.offer((0..30).map(|name| file("eng", "A", name)).collect());
    let prefs = prefers(Some(Lang::EN), None);
    assert_eq!(load(&mut state, &prefs, None).len(), PER_LANGUAGE);
    // Choosing it again asks for more.
    state.choose(Choice::Lang(Lang::EN), &[]);
    let more = load(&mut state, &prefs, None);
    assert_eq!(more.len(), PER_LANGUAGE);
    assert_eq!(more[0].url.path(), format!("/eng/{PER_LANGUAGE}.srt"));
}

#[test]
fn the_hosts_own_file_loads_past_the_languages_share() {
    let mut state = State::default();
    state.offer((0..30).map(|name| file("eng", "A", name)).collect());
    let prefs = prefers(Some(Lang::EN), None);
    assert_eq!(load(&mut state, &prefs, None).len(), PER_LANGUAGE);
    let shown = file("eng", "A", PER_LANGUAGE);
    let host = TrackKey {
        language: Some("eng".into()),
        title: None,
        codec: None,
        external: true,
        source: Some(panorama_mpv::subtitle_source(shown.url.as_str())),
    };
    let loaded = load(&mut state, &prefs, Some(&host));
    let paths: Vec<_> = loaded.iter().map(|file| file.url.path()).collect();
    assert_eq!(paths, [shown.url.path()]);
}

#[test]
fn files_made_for_the_release_go_first_and_only_once() {
    let mut state = State::default();
    state.offer(vec![file("eng", "A", 0), file("eng", "A", 1)]);
    state.offer_first(vec![file("eng", "A", 2), file("eng", "A", 1)]);
    let files = load(&mut state, &prefers(Some(Lang::EN), None), None);
    let paths: Vec<_> = files.iter().map(|file| file.url.path()).collect();
    assert_eq!(paths, ["/eng/2.srt", "/eng/1.srt", "/eng/0.srt"]);
}

#[test]
fn following_the_host_loads_the_language_the_host_shows() {
    let mut state = offered();
    let shown = file("jpn", "OpenSubtitles", 3);
    let host = TrackKey {
        language: Some("jpn".into()),
        title: Some(shown.addon.clone()),
        codec: Some("subrip".into()),
        external: true,
        source: Some(panorama_mpv::subtitle_source(shown.url.as_str())),
    };
    let files = load(&mut state, &prefers(None, None), Some(&host));
    assert_eq!(langs_of(&files), ["jpn"; 4]);
    assert_eq!(files[0], shown, "the very same file first");
}

#[test]
fn a_variant_of_the_preferred_language_stands_in_for_it() {
    let chinese = |id, tag| track(id, Some(tag), "", "subrip", false);
    let simplified = lang("zh-Hans");
    let mut state = State::default();
    let mut tracks = vec![track(1, Some("eng"), "", "subrip", false), chinese(2, "zh")];
    let restore = |state: &mut State, tracks: &[Track]| {
        state.restore(simplified, Some(Lang::EN), None, tracks)
    };
    assert_eq!(restore(&mut state, &tracks), Some(2), "before the fallback");
    select(&mut tracks, Some(2));
    tracks.push(chinese(3, "zh-Hans"));
    assert_eq!(restore(&mut state, &tracks), Some(3), "the language itself");
    let mut brazilian = State::default();
    let portuguese = [track(1, Some("pt-BR"), "", "subrip", false)];
    assert_eq!(
        brazilian.restore(lang("pt"), None, None, &portuguese),
        Some(1)
    );

    // Listing only the preferred languages goes by the same rule.
    let prefs = SubtitlePreferences {
        preferred_only: true,
        ..prefers(Some(simplified), Some(lang("pt")))
    };
    let shown = |tracks: &[Track]| {
        let view = State::default().view(tracks).for_preferences(&prefs);
        view.languages[1..].to_vec()
    };
    let list = [
        chinese(1, "zh"),
        track(2, Some("pob"), "", "subrip", false),
        track(3, Some("fra"), "", "subrip", false),
    ];
    assert_eq!(
        shown(&list),
        [Choice::Lang(lang("pt-br")), Choice::Lang(lang("zh"))]
    );
    assert_eq!(
        shown(&[chinese(1, "zh"), chinese(2, "zh-Hans")]),
        [Choice::Lang(simplified)]
    );

    // And so does loading the addons' files.
    let mut state = State::default();
    state.offer(vec![
        file("chi", "A", 0),
        file("pob", "A", 0),
        file("fra", "A", 0),
    ]);
    assert_eq!(langs_of(&load(&mut state, &prefs, None)), ["chi", "pob"]);
}

#[test]
fn secondary_is_a_fallback_until_the_primary_arrives_or_the_viewer_chooses() {
    let mut tracks = vec![track(3, Some("ind"), "Indonesian", "subrip", false)];
    let restore =
        |state: &mut State, tracks: &[Track]| state.restore(Lang::EN, Some(Lang::ID), None, tracks);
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
        language: Some(Lang::ID),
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
        [Choice::Off, Choice::Lang(Lang::ID)]
    );
    prefs.secondary_language = Some(Lang::EN);
    assert_eq!(languages(&prefs, &tracks).len(), 3);
    prefs.secondary_language = None;
    select(&mut tracks, Some(1));
    assert_eq!(languages(&prefs, &tracks).len(), 3);
    select(&mut tracks, None);
    prefs.language = None;
    assert_eq!(languages(&prefs, &tracks).len(), 4, "nothing preferred");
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

const CORRECTED: Option<Timing> = Some(Timing::Fixed(Change::Cuts(1)));

#[test]
fn a_correction_replaces_the_viewers_delay_and_undo_gives_it_back() {
    let user = UserDelay::new(-2.0);
    for timing in [
        None,
        Some(Timing::Checking),
        Some(Timing::Right),
        Some(Timing::Unfixed(Why::Unsure)),
    ] {
        assert_eq!(effective_delay(user, timing), -2.0, "{timing:?}");
    }
    assert_eq!(effective_delay(user, CORRECTED), 0.0);
    assert_eq!(effective_delay(user, None), -2.0, "undone");
}

#[test]
fn checks_undos_and_track_switches_in_any_order_lose_nothing() {
    let user = UserDelay::new(1.5);
    let steps = [None, Some(Timing::Checking), CORRECTED, Some(Timing::Right)];
    for first in steps {
        for second in steps {
            for timing in [first, second, first] {
                let expected = if timing == CORRECTED { 0.0 } else { 1.5 };
                assert_eq!(effective_delay(user, timing), expected);
            }
        }
    }
}

#[test]
fn a_delay_set_on_a_corrected_track_is_the_viewers_latest_word() {
    let mut user = UserDelay::new(-2.0);
    user.set(0.5, CORRECTED);
    assert_eq!(effective_delay(user, CORRECTED), 0.5);
    assert_eq!(effective_delay(user, None), 0.5, "undone");
    assert_eq!(effective_delay(user, CORRECTED), 0.5, "corrected again");
    // Nudged and put back: the delay from before still stands for the other tracks.
    user.set(0.0, CORRECTED);
    assert_eq!(effective_delay(user, CORRECTED), 0.0);
    assert_eq!(effective_delay(user, None), -2.0);
}

#[test]
fn a_delay_set_on_an_uncorrected_track_never_adds_to_a_correction() {
    let mut user = UserDelay::default();
    user.set(0.5, CORRECTED);
    user.set(1.0, Some(Timing::Right));
    assert_eq!(effective_delay(user, None), 1.0);
    assert_eq!(effective_delay(user, CORRECTED), 0.0);
    user.set(0.0, None);
    assert_eq!(effective_delay(user, None), 0.0, "reset");
}

#[test]
fn another_source_keeps_the_delay_and_drops_what_was_set_on_a_correction() {
    let mut user = UserDelay::new(-2.0);
    user.forget_corrections();
    assert_eq!(user, UserDelay::new(-2.0));
    user.set(0.5, CORRECTED);
    user.forget_corrections();
    assert_eq!(effective_delay(user, None), 0.5);
    assert_eq!(effective_delay(user, CORRECTED), 0.0);
}

/// The track mpv lists for an addon's file.
fn loaded(id: i64, file: &SubtitleSource) -> Track {
    Track {
        external: true,
        source: Some(panorama_mpv::subtitle_source(file.url.as_str())),
        ..track(id, Some(&file.lang), &file.addon, "subrip", false)
    }
}

#[test]
fn a_slow_addons_files_are_listed_but_do_not_replace_what_was_picked() {
    let mut prefs = prefers(Some(Lang::EN), Some(Lang::ID));
    prefs.source = Some(Source::Addon("Slow".into()));
    let remembered = prefs.source.clone();
    let restore = |state: &mut State, tracks: &[Track]| {
        state.restore(Lang::EN, Some(Lang::ID), remembered.as_ref(), tracks)
    };
    // What the fast addon has: the language itself, or only the fallback.
    for picked in ["eng", "ind"] {
        let mut state = State::default();
        state.offer(vec![file(picked, "Fast", 0)]);
        let fast = load(&mut state, &prefs, None);
        let mut tracks = vec![loaded(1, &fast[0])];
        assert_eq!(restore(&mut state, &tracks), Some(1));
        select(&mut tracks, Some(1));

        // Both lookups name the same files; one is the fast addon's again.
        let late = vec![file("eng", "Slow", 5), file(picked, "Fast", 0)];
        state.offer(late.clone());
        state.offer_first(late);
        let slow = load(&mut state, &prefs, None);
        assert_eq!(slow, [file("eng", "Slow", 5)], "each file once");
        tracks.push(loaded(2, &slow[0]));
        assert_eq!(restore(&mut state, &tracks), None, "{picked} stays on");

        // It is there to be picked by hand, and another source starts afresh with it.
        state.choose(Choice::Lang(Lang::EN), &tracks);
        assert!(state.view(&tracks).tracks.iter().any(|row| row.id == 2));
        state.reset();
        select(&mut tracks, None);
        assert_eq!(restore(&mut state, &tracks), Some(2));
    }
}

#[test]
fn a_slow_addons_file_shows_when_nothing_else_could() {
    let prefs = prefers(Some(Lang::EN), None);
    let mut state = State::default();
    state.offer(vec![file("fra", "Fast", 0)]);
    assert!(load(&mut state, &prefs, None).is_empty());
    state.offer(vec![file("eng", "Slow", 1)]);
    let slow = load(&mut state, &prefs, None);
    let tracks = [loaded(1, &slow[0])];
    assert_eq!(state.restore(Lang::EN, None, None, &tracks), Some(1));
}

#[test]
fn a_language_picked_while_waiting_plays_the_first_file_and_keeps_it() {
    let mut prefs = prefers(Some(Lang::EN), None);
    prefs.source = Some(Source::Addon("Slow".into()));
    let mut state = State::default();
    state.offer(vec![file("fra", "Fast", 0)]);
    state.choose(Choice::Lang(lang("fr")), &[]);
    let fast = load(&mut state, &prefs, None);
    let mut tracks = vec![loaded(1, &fast[0])];
    assert_eq!(state.arrived(&tracks), Some(1));
    select(&mut tracks, Some(1));
    state.offer(vec![file("fra", "Slow", 1), file("eng", "Slow", 2)]);
    for slow in load(&mut state, &prefs, None) {
        tracks.push(loaded(tracks.len() as i64 + 1, &slow));
    }
    assert_eq!(tracks.len(), 3);
    assert_eq!(state.arrived(&tracks), None);
    let source = prefs.source.as_ref();
    assert_eq!(state.restore(Lang::EN, None, source, &tracks), None);
}
