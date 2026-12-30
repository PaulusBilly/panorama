use super::*;

fn key(id: &str) -> LookupKey {
    (Kind::Movie, id.to_owned())
}

fn groups() -> Arc<Vec<StreamGroup>> {
    let StreamsEvent::Groups(groups) = crate::fixtures::streams(false) else {
        unreachable!()
    };
    groups
}

const TEST_ROUTE: &str = "192.168.1.5";

/// Starts or joins like the app does, counting the lookups actually started.
fn ensure(
    lookups: &mut SourceLookups,
    key: &LookupKey,
    again: bool,
    ttl: Duration,
    kept: bool,
    now: Instant,
    started: &mut Vec<u64>,
) -> bool {
    lookups.ensure(
        key.clone(),
        again,
        ttl,
        kept,
        now,
        Some(TEST_ROUTE.to_owned()),
        |token| {
            started.push(token);
            Task::ready(())
        },
    )
}

fn drain(receiver: &mut (impl Stream<Item = StreamsEvent> + Unpin)) -> (Vec<StreamsEvent>, bool) {
    let mut events = vec![];
    loop {
        match futures::FutureExt::now_or_never(receiver.next()) {
            Some(Some(event)) => events.push(event),
            other => return (events, other.is_some()),
        }
    }
}

#[test]
fn a_film_page_and_a_play_share_one_lookup_while_it_runs() {
    let now = Instant::now();
    let mut lookups = SourceLookups::default();
    let mut started = vec![];
    let film = key("tt1");
    assert!(ensure(
        &mut lookups,
        &film,
        false,
        FRESH,
        true,
        now,
        &mut started
    ));
    assert!(!ensure(
        &mut lookups,
        &film,
        false,
        FRESH,
        true,
        now,
        &mut started
    ));
    assert!(!ensure(
        &mut lookups,
        &film,
        false,
        LAUNCH_FRESH,
        false,
        now,
        &mut started
    ));
    assert_eq!(started.len(), 1);
    // The same id under another kind is another request path, so another lookup.
    let show = (Kind::Series, "tt1".to_owned());
    assert!(ensure(
        &mut lookups,
        &show,
        false,
        FRESH,
        true,
        now,
        &mut started
    ));
    assert_eq!(started.len(), 2);
}

#[test]
fn a_late_joiner_gets_the_partial_answer_then_the_rest() {
    let now = Instant::now();
    let mut lookups = SourceLookups::default();
    let film = key("tt1");
    let mut started = vec![];
    ensure(&mut lookups, &film, false, FRESH, true, now, &mut started);
    let token = started[0];
    let partial = Arc::new(groups()[..1].to_vec());
    assert!(lookups.apply(&film, token, StreamsEvent::Groups(partial.clone())));
    let mut play = lookups.subscribe(&film).unwrap();
    assert!(lookups.apply(&film, token, StreamsEvent::Groups(groups())));
    lookups.finish(&film, token);
    let (events, ended) = drain(&mut play);
    assert_eq!(
        events,
        [
            StreamsEvent::Groups(partial),
            StreamsEvent::Groups(groups())
        ]
    );
    assert!(ended);
    // Joining a finished lookup replays it and ends at once.
    let (events, ended) = drain(&mut lookups.subscribe(&film).unwrap());
    assert_eq!(events, [StreamsEvent::Groups(groups())]);
    assert!(ended);
}

#[test]
fn every_consumer_holds_the_same_rows_as_the_lookup() {
    let now = Instant::now();
    let mut lookups = SourceLookups::default();
    let film = key("tt1");
    let mut started = vec![];
    ensure(&mut lookups, &film, false, FRESH, true, now, &mut started);
    let mut plays = [(); 3].map(|()| lookups.subscribe(&film).unwrap());
    let (partial, all) = (groups(), groups());
    for answer in [&partial, &all] {
        lookups.apply(&film, started[0], StreamsEvent::Groups(answer.clone()));
    }
    lookups.finish(&film, started[0]);
    let same = |event: &StreamsEvent, sent: &Arc<Vec<StreamGroup>>| matches!(event, StreamsEvent::Groups(got) if Arc::ptr_eq(got, sent));
    for play in &mut plays {
        let (events, ended) = drain(play);
        assert!(ended && events.len() == 2);
        assert!(same(&events[0], &partial) && same(&events[1], &all));
    }
    // So does a play that joins once it has finished.
    let (events, _) = drain(&mut lookups.subscribe(&film).unwrap());
    assert!(events.len() == 1 && same(&events[0], &all));
    drop(events);
    // A replaced answer is let go; only the test and the lookup still hold the last one.
    assert_eq!(
        (Arc::strong_count(&partial), Arc::strong_count(&all)),
        (1, 2)
    );
    lookups.invalidate();
    assert_eq!(Arc::strong_count(&all), 1);
}

#[test]
fn retry_asks_once_more_and_carries_the_waiting_play_over() {
    let now = Instant::now();
    let mut lookups = SourceLookups::default();
    let film = key("tt1");
    let mut started = vec![];
    ensure(&mut lookups, &film, false, FRESH, true, now, &mut started);
    let mut play = lookups.subscribe(&film).unwrap();
    ensure(&mut lookups, &film, true, FRESH, true, now, &mut started);
    assert_eq!(started.len(), 2);
    // The replaced lookup's answer arrives late and is dropped.
    assert!(!lookups.apply(&film, started[0], StreamsEvent::Groups(groups())));
    assert!(lookups.get(Kind::Movie, "tt1").unwrap().groups.is_empty());
    assert!(lookups.apply(&film, started[1], StreamsEvent::Groups(groups())));
    let (events, ended) = drain(&mut play);
    assert_eq!(events, [StreamsEvent::Groups(groups())]);
    assert!(!ended);
}

#[test]
fn an_account_or_addon_change_forgets_every_answer_and_drops_late_ones() {
    let now = Instant::now();
    let mut lookups = SourceLookups::default();
    let (film, other) = (key("tt1"), key("tt2"));
    let mut started = vec![];
    ensure(&mut lookups, &film, false, FRESH, true, now, &mut started);
    ensure(&mut lookups, &other, false, FRESH, true, now, &mut started);
    assert!(lookups.apply(&other, started[1], StreamsEvent::Groups(groups())));
    lookups.finish(&other, started[1]);
    let mut play = lookups.subscribe(&film).unwrap();
    assert!(lookups.apply(&film, started[0], StreamsEvent::Groups(groups())));
    let mut cached = lookups.subscribe(&other).unwrap();
    let waiting = lookups.invalidate();
    assert_eq!(drain(&mut cached), (vec![], true));
    assert!(lookups.get(Kind::Movie, "tt2").is_none());
    assert!(!lookups.apply(&film, started[0], StreamsEvent::Groups(groups())));
    // The waiting play is told to discard the old account's sources and follows a new lookup.
    assert_eq!(waiting.len(), 1);
    let (events, _) = drain(&mut play);
    assert_eq!(events, [StreamsEvent::Groups(Arc::default())]);
    let (waiting_key, subscribers) = waiting.into_iter().next().unwrap();
    lookups.begin(
        waiting_key,
        false,
        subscribers,
        now,
        Some(TEST_ROUTE.to_owned()),
        |token| {
            started.push(token);
            Task::ready(())
        },
    );
    assert!(!ensure(
        &mut lookups,
        &film,
        false,
        FRESH,
        true,
        now,
        &mut started
    ));
    assert!(lookups.apply(&film, started[2], StreamsEvent::NoSources));
    let (events, _) = drain(&mut play);
    assert_eq!(events, [StreamsEvent::NoSources]);
}

#[test]
fn a_lookup_with_no_addon_to_ask_is_retried_soon_not_kept_for_ten_minutes() {
    let now = Instant::now();
    let mut lookups = SourceLookups::default();
    let film = key("tt1");
    let mut started = vec![];
    ensure(&mut lookups, &film, false, FRESH, true, now, &mut started);
    lookups.apply(&film, started[0], StreamsEvent::NoSources);
    lookups.finish(&film, started[0]);
    assert!(lookups.fresh(
        &film,
        now + Duration::from_secs(14),
        FRESH,
        Some(TEST_ROUTE)
    ));
    assert!(!lookups.fresh(
        &film,
        now + Duration::from_secs(16),
        FRESH,
        Some(TEST_ROUTE)
    ));
}

#[test]
fn a_failed_lookup_can_recover_on_the_next_visit() {
    let now = Instant::now();
    let mut lookups = SourceLookups::default();
    let film = key("a");
    let mut started = vec![];
    ensure(&mut lookups, &film, false, FRESH, true, now, &mut started);
    lookups.apply(
        &film,
        started[0],
        StreamsEvent::Failed(FailureKind::Offline),
    );
    lookups.finish(&film, started[0]);
    assert!(!lookups.fresh(
        &film,
        now + Duration::from_secs(16),
        FRESH,
        Some(TEST_ROUTE)
    ));
    // A play joining it later still learns it failed.
    let (events, ended) = drain(&mut lookups.subscribe(&film).unwrap());
    assert_eq!(events, [StreamsEvent::Failed(FailureKind::Offline)]);
    assert!(ended);
}

#[test]
fn a_finished_lookup_serves_the_page_for_ten_minutes_but_a_play_for_two() {
    let now = Instant::now();
    let mut lookups = SourceLookups::default();
    let film = key("a");
    let mut started = vec![];
    ensure(&mut lookups, &film, false, FRESH, true, now, &mut started);
    lookups.apply(&film, started[0], StreamsEvent::Groups(groups()));
    lookups.finish(&film, started[0]);
    let later = now + Duration::from_secs(3 * 60);
    assert!(lookups.fresh(&film, later, FRESH, Some(TEST_ROUTE)));
    assert!(!lookups.fresh(&film, later, LAUNCH_FRESH, Some(TEST_ROUTE)));
    assert!(!lookups.fresh(
        &film,
        now + Duration::from_secs(600),
        FRESH,
        Some(TEST_ROUTE)
    ));
}

#[test]
fn a_route_change_invalidates_a_cached_lookup_even_while_young() {
    let now = Instant::now();
    let mut lookups = SourceLookups::default();
    let film = key("tt-warp");
    let mut started = vec![];
    assert!(ensure(
        &mut lookups,
        &film,
        false,
        FRESH,
        true,
        now,
        &mut started
    ));
    lookups.apply(&film, started[0], StreamsEvent::Groups(groups()));
    lookups.finish(&film, started[0]);
    let soon = now + Duration::from_secs(5);
    assert!(lookups.fresh(&film, soon, FRESH, Some(TEST_ROUTE)));
    assert!(!lookups.fresh(&film, soon, FRESH, Some("172.16.0.2")));
    let restarted = lookups.ensure(
        film.clone(),
        false,
        FRESH,
        true,
        soon,
        Some("172.16.0.2".to_owned()),
        |token| {
            started.push(token);
            Task::ready(())
        },
    );
    assert!(restarted);
    assert_eq!(started.len(), 2);
}

#[test]
fn a_lookup_only_a_play_waited_on_stops_when_the_play_goes() {
    let now = Instant::now();
    let mut lookups = SourceLookups::default();
    let (opened, played, shared) = (key("a"), key("b"), key("c"));
    let mut started = vec![];
    ensure(&mut lookups, &opened, false, FRESH, true, now, &mut started);
    ensure(
        &mut lookups,
        &played,
        false,
        LAUNCH_FRESH,
        false,
        now,
        &mut started,
    );
    ensure(
        &mut lookups,
        &shared,
        false,
        LAUNCH_FRESH,
        false,
        now,
        &mut started,
    );
    let first = lookups.subscribe(&played).unwrap();
    let second = lookups.subscribe(&shared).unwrap();
    let third = lookups.subscribe(&shared).unwrap();
    drop((first, second));
    lookups.release();
    assert!(lookups.get(Kind::Movie, "a").is_some());
    assert!(lookups.get(Kind::Movie, "b").is_none());
    // One consumer leaving leaves the lookup running for the other.
    assert!(lookups.get(Kind::Movie, "c").is_some());
    drop(third);
    lookups.release();
    assert!(lookups.get(Kind::Movie, "c").is_none());
}

#[test]
fn finished_lookups_are_bounded_but_running_ones_are_never_dropped() {
    let now = Instant::now();
    let mut lookups = SourceLookups::default();
    let mut started = vec![];
    for index in 0..KEPT + 10 {
        let film = key(&format!("tt{index}"));
        let at = now + Duration::from_millis(index as u64);
        ensure(&mut lookups, &film, false, FRESH, true, at, &mut started);
        lookups.finish(&film, *started.last().unwrap());
    }
    assert!(lookups.films.len() <= KEPT);
    assert!(lookups.get(Kind::Movie, "tt0").is_none());

    let mut running = SourceLookups::default();
    for index in 0..KEPT + 10 {
        let film = key(&format!("tt{index}"));
        ensure(&mut running, &film, false, FRESH, true, now, &mut started);
    }
    assert_eq!(running.films.len(), KEPT + 10);
    for index in 0..KEPT + 10 {
        let film = key(&format!("tt{index}"));
        running.finish(&film, running.films[&film].token);
    }
    assert_eq!(running.films.len(), KEPT);
}

#[test]
fn a_lookup_has_a_fault_only_when_every_addon_failed() {
    let failed = |kind| StreamGroup {
        state: StreamState::Failed(kind),
        ..groups()[0].clone()
    };
    let mut lookups = SourceLookups::default();
    let mut finish = |id: &str, events: Vec<StreamsEvent>| {
        let mut started = vec![];
        let film = key(id);
        let now = Instant::now();
        ensure(&mut lookups, &film, false, FRESH, true, now, &mut started);
        for event in events {
            lookups.apply(&film, started[0], event);
        }
        assert_eq!(lookups.finish(&film, started[0] + 100), None, "replaced");
        lookups.finish(&film, started[0])
    };
    let answers = |groups| vec![StreamsEvent::Groups(Arc::new(groups))];
    let timeout = || failed(FailureKind::Timeout);
    assert_eq!(
        finish("a", answers(vec![timeout(), timeout()])),
        Some(FailureKind::Timeout)
    );
    assert_eq!(
        finish("b", answers(vec![timeout(), groups()[0].clone()])),
        None
    );
    assert_eq!(finish("c", vec![]), None);
    assert_eq!(finish("d", vec![StreamsEvent::NoSources]), None);
    let offline = StreamsEvent::Failed(FailureKind::Offline);
    assert_eq!(finish("e", vec![offline]), Some(FailureKind::Offline));
}

#[test]
fn a_slow_lookup_says_so_keeps_asking_and_takes_the_late_answer() {
    let now = Instant::now();
    let mut lookups = SourceLookups::default();
    let film = key("tt1");
    let mut started = vec![];
    ensure(&mut lookups, &film, false, FRESH, true, now, &mut started);
    let late = Arc::new(vec![StreamGroup {
        state: StreamState::Failed(FailureKind::Timeout),
        ..groups()[0].clone()
    }]);
    lookups.apply(&film, started[0], StreamsEvent::Slow(late.clone()));
    let lookup = lookups.get(Kind::Movie, "tt1").unwrap();
    assert!(lookup.slow && !lookup.finished && lookup.first_answer.is_none());
    // Whoever joins now learns it is late, and still gets the answer.
    let mut play = lookups.subscribe(&film).unwrap();
    lookups.apply(&film, started[0], StreamsEvent::Groups(groups()));
    let (events, ended) = drain(&mut play);
    assert_eq!(
        events,
        [StreamsEvent::Slow(late), StreamsEvent::Groups(groups())]
    );
    assert!(!ended);
    let lookup = lookups.get(Kind::Movie, "tt1").unwrap();
    assert!(!lookup.slow && lookup.first_answer.is_some());
    // Asking again leaves a lookup that isn't late alone, and starts a late one over.
    lookups.give_up_on(Kind::Movie, "tt1");
    assert!(lookups.get(Kind::Movie, "tt1").is_some());
    lookups.apply(&film, started[0], StreamsEvent::Slow(groups()));
    lookups.give_up_on(Kind::Movie, "tt1");
    assert!(lookups.get(Kind::Movie, "tt1").is_none());
}

#[test]
fn an_episodes_own_streams_join_whatever_the_addons_answer() {
    let now = Instant::now();
    let own = |name: &str| StreamGroup {
        name: name.into(),
        ..groups()[0].clone()
    };
    let episode = |id: &str, streams: Option<StreamGroup>| Episode {
        id: id.into(),
        streams: streams.map(Arc::new),
        ..crate::fixtures::details(crate::fixtures::SHOW)
            .unwrap()
            .episodes[0]
            .clone()
    };
    let names = |lookups: &SourceLookups, id: &str| -> Vec<String> {
        let lookup = lookups.get(Kind::Movie, id).unwrap();
        lookup
            .groups
            .iter()
            .map(|group| group.name.clone())
            .collect()
    };
    let mut lookups = SourceLookups::default();
    let (early, late) = (key("ep1"), key("ep2"));
    let mut started = vec![];
    assert!(!lookups.embed(
        Kind::Movie,
        &[episode("ep1", Some(own("Library"))), episode("ep2", None)]
    ));
    ensure(&mut lookups, &early, false, FRESH, true, now, &mut started);
    ensure(&mut lookups, &late, false, FRESH, true, now, &mut started);
    // Known before the lookup starts, they play before any addon answers.
    assert_eq!(names(&lookups, "ep1"), ["Library"]);
    // Embedding under another title kind leaves Movie's embedded sources alone.
    assert!(!lookups.embed(Kind::Series, &[episode("ep1", Some(own("OtherKind")))]));
    assert_eq!(names(&lookups, "ep1"), ["Library"]);
    // No stream addon to ask is no reason to lose them.
    lookups.apply(&early, started[0], StreamsEvent::NoSources);
    lookups.finish(&early, started[0]);
    assert_eq!(names(&lookups, "ep1"), ["Library"]);
    // The link the last play used stays first.
    let saved = own(crate::playback::selection::SAVED_GROUP);
    let answer = Arc::new(vec![saved, own("Fixture")]);
    lookups.apply(&late, started[1], StreamsEvent::Groups(answer));
    let mut play = lookups.subscribe(&late).unwrap();
    drain(&mut play);
    assert!(lookups.embed(Kind::Movie, &[episode("ep2", Some(own("Library")))]));
    assert_eq!(
        names(&lookups, "ep2"),
        ["Last played", "Library", "Fixture"]
    );
    assert_eq!(drain(&mut play).0.len(), 1);
    // The same details again change nothing; new ones replace the old group.
    assert!(!lookups.embed(Kind::Movie, &[episode("ep2", Some(own("Library")))]));
    assert!(lookups.embed(Kind::Movie, &[episode("ep2", Some(own("Newer")))]));
    assert_eq!(names(&lookups, "ep2"), ["Last played", "Newer", "Fixture"]);
    // Evicting when full preserves embedded groups for active lookups.
    for index in 0..EMBEDDED {
        lookups.embedded.insert(
            (Kind::Series, format!("filler-{index}")),
            Arc::new(own("Filler")),
        );
    }
    lookups.embed(Kind::Series, &[episode("overflow", Some(own("Overflow")))]);
    assert!(lookups.embedded.contains_key(&late));
    lookups.invalidate();
    ensure(&mut lookups, &early, false, FRESH, true, now, &mut started);
    assert!(names(&lookups, "ep1").is_empty(), "another account's");
}

/// Prints the fixed size of a cached lookup and its rows, for the memory estimate in
/// `crates/panorama-core/ADDON_LOOKUPS.md`. Run with `--ignored --nocapture`.
#[test]
#[ignore = "prints sizes"]
fn print_entry_sizes() {
    use panorama_core::addons::StreamSource;
    println!(
        "SourceLookup {} B, key {} B, StreamGroup {} B, StreamSource {} B",
        std::mem::size_of::<SourceLookup>(),
        std::mem::size_of::<LookupKey>(),
        std::mem::size_of::<StreamGroup>(),
        std::mem::size_of::<StreamSource>(),
    );
}

#[test]
fn a_clicked_show_asks_for_the_episode_it_stands_at_and_never_guesses_one() {
    let mut show = crate::fixtures::details("tmdb:200").unwrap();
    let first = show.episodes[0].id.clone();
    assert_eq!(
        opening_id(&show, Some("tmdb:200:2:1")),
        Some("tmdb:200:2:1")
    );
    assert_eq!(opening_id(&show, None), Some(first.as_str()));
    show.episodes.clear();
    assert_eq!(opening_id(&show, None), None);
    let film = crate::fixtures::details("tmdb:100").unwrap();
    assert_eq!(opening_id(&film, None), Some("tmdb:100"));
}

#[test]
fn a_resume_id_is_taken_from_a_card_of_the_same_kind() {
    let show = crate::fixtures::details("tmdb:200").unwrap();
    let cards = [crate::continue_watching::ContinueCard {
        film: std::sync::Arc::new(show.clone()),
        resume: panorama_core::stremio::ResumePoint {
            offset_secs: 0.0,
            duration_secs: 0.0,
            video_id: Some("tmdb:200:1:2".into()),
        },
        progress: 0.0,
        up_next: true,
    }];
    assert_eq!(continued_at(&cards, &show), Some("tmdb:200:1:2"));
    let mut film = show.clone();
    film.kind = Kind::Movie;
    assert_eq!(continued_at(&cards, &film), None);
}
