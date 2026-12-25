use super::*;

/// A search card already carrying everything a Home card shows, so it needs no details request.
fn complete(id: &str, name: &str) -> Value {
    let mut film = movie(id, name);
    film["background"] = json!("https://images.test/backdrop.jpg");
    film["director"] = json!(["A Director"]);
    film["country"] = json!("France");
    film
}

fn search_addon(host: &str) -> Descriptor {
    addon(
        host,
        host,
        json!([{"id":"find","type":"movie","extra":[{"name":"search","isRequired":true}]}]),
        json!(["meta"]),
        Value::Null,
    )
}

#[tokio::test(start_paused = true)]
async fn search_enriches_results_missing_only_release_info() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let addons = [search_addon("search.test")];
    let mut original = movie("custom:year", "Original");
    original.as_object_mut().unwrap().remove("releaseInfo");
    fake.set(
        "search.test",
        "catalog",
        "find",
        Reply::json(json!({"metas":[original]})),
    );
    let mut details = movie("custom:year", "Metadata name");
    details["releaseInfo"] = json!("2025");
    details["poster"] = json!("https://images.test/metadata.jpg");
    fake.set(
        "search.test",
        "meta",
        "custom:year",
        Reply::json(json!({"meta":details})),
    );
    let events = client.search(&addons, "film").collect::<Vec<_>>().await;
    assert!(matches!(&events[0], ResourceEvent::Fresh(items) if items[0].release_info.is_none()));
    let ResourceEvent::Fresh(items) = events.last().unwrap() else {
        panic!("expected enriched results");
    };
    assert_eq!(items[0].release_info.as_deref(), Some("2025"));
    assert_eq!(items[0].name, "Original");
    assert_eq!(
        items[0].poster.as_ref().unwrap().as_str(),
        "https://images.test/poster.jpg"
    );
    assert_eq!(fake.hosts(), ["search.test", "search.test"]);
}

#[tokio::test(start_paused = true)]
async fn search_queries_at_most_four_search_capable_catalogs() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let mut addons = vec![home_addon("no-search.test")];
    addons.extend((0..6).map(|index| search_addon(&format!("search{index}.test"))));
    for index in 0..6 {
        fake.set(
            &format!("search{index}.test"),
            "catalog",
            "find",
            Reply::json(
                json!({"metas":[complete(&format!("tt{index}"), &format!("Film {index}"))]}),
            )
            .delayed(1),
        );
    }
    let events = client.search(&addons, " movie ").collect::<Vec<_>>().await;
    let ResourceEvent::Fresh(items) = &events[0] else {
        panic!("expected fresh");
    };
    assert_eq!(items.len(), 4);
    assert_eq!(
        fake.hosts(),
        [
            "search0.test",
            "search1.test",
            "search2.test",
            "search3.test"
        ]
    );
    assert_eq!(fake.maximum.load(Ordering::SeqCst), 4);
    assert!(fake.calls.lock().unwrap().iter().all(|(_, path)| {
        path.get_extra_first_value("search").map(String::as_str) == Some("movie")
    }));
}

#[tokio::test(start_paused = true)]
async fn search_fills_first_twenty_thin_results_four_at_a_time() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let addons = [search_addon("search.test")];
    let metas = (0..25).map(|index| json!({"id":format!("custom:{index}"),"type":"movie","name":format!("Film {index}")})).collect::<Vec<_>>();
    fake.set(
        "search.test",
        "catalog",
        "find",
        Reply::json(json!({"metas":metas})),
    );
    for index in 0..25 {
        fake.set(
            "search.test",
            "meta",
            &format!("custom:{index}"),
            Reply::json(
                json!({"meta":movie(&format!("custom:{index}"), &format!("Filled {index}"))}),
            )
            .delayed(if index == 0 { 2 } else { 1 }),
        );
    }
    let events = client.search(&addons, "movie").collect::<Vec<_>>().await;
    assert_eq!(fake.maximum.load(Ordering::SeqCst), 4);
    let ResourceEvent::Fresh(items) = events.last().unwrap() else {
        panic!("expected fresh");
    };
    assert_eq!(items.len(), 25);
    assert!(items[..20].iter().all(|film| film.poster.is_some()));
    assert!(items[20..].iter().all(|film| film.poster.is_none()));
    let calls = fake.calls.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|(_, path)| path.resource == "meta")
            .count(),
        20
    );
    assert!(
        !calls
            .iter()
            .any(|(_, path)| path.resource == "meta" && path.id == "custom:20")
    );
    assert!(events.len() > 2);
    assert!(events.iter().any(|event| matches!(event, ResourceEvent::Fresh(items) if items[0].poster.is_none() && items[1].poster.is_some())));
}

#[tokio::test(start_paused = true)]
async fn search_merges_in_account_order_deduplicates_and_bounds_query() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let addons = [search_addon("first.test"), search_addon("second.test")];
    fake.set(
        "first.test",
        "catalog",
        "find",
        Reply::json(json!({"metas":[complete("tt1","First"), complete("tt2","Two")]})).delayed(2),
    );
    fake.set(
        "second.test",
        "catalog",
        "find",
        Reply::json(json!({"metas":[complete("tt1","Duplicate"), complete("tt3","Three")]}))
            .delayed(1),
    );
    let events = client
        .search(&addons, &format!(" {} ", "é".repeat(110)))
        .collect::<Vec<_>>()
        .await;
    let Some(ResourceEvent::Fresh(items)) = events.last() else {
        panic!("expected fresh");
    };
    assert_eq!(
        items
            .iter()
            .map(|film| film.name.as_str())
            .collect::<Vec<_>>(),
        ["First", "Two", "Three"]
    );
    assert!(
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .all(|(_, path)| path.extra[0].value.chars().count() == 100)
    );
    fake.calls.lock().unwrap().clear();
    assert_eq!(
        client.search(&addons, " \t\n ").collect::<Vec<_>>().await,
        [ResourceEvent::Fresh(vec![])]
    );
    assert!(fake.hosts().is_empty());
}

#[tokio::test(start_paused = true)]
async fn search_offline_and_isolated_failure_and_enrichment_failure() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let addons = [search_addon("offline.test")];
    fake.set(
        "offline.test",
        "catalog",
        "find",
        Reply::error(FailureKind::Offline),
    );
    assert_eq!(
        client.search(&addons, "film").collect::<Vec<_>>().await,
        [ResourceEvent::Failed(FailureKind::Offline)]
    );
    fake.set(
        "offline.test",
        "catalog",
        "find",
        Reply::json(json!({"metas":[
            {"id":"custom:0","type":"movie","name":"Missing details"},
            {"id":"custom:1","type":"movie","name":"Fill succeeds"}
        ]})),
    );
    fake.set(
        "offline.test",
        "meta",
        "custom:1",
        Reply::json(json!({"meta":movie("custom:1","Filled")})),
    );
    let events = client.search(&addons, "film").collect::<Vec<_>>().await;
    assert!(
        matches!(events.last(), Some(ResourceEvent::Fresh(items)) if items[1].poster.is_some())
    );
    let combined = [addons[0].clone(), search_addon("down.test")];
    assert!(
        client
            .search(&combined, "film")
            .collect::<Vec<_>>()
            .await
            .iter()
            .any(|event| matches!(event, ResourceEvent::Fresh(items) if items.len() == 2))
    );
}

#[tokio::test(start_paused = true)]
async fn search_results_survive_an_offline_catalog_or_enrichment() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let addons = [search_addon("up.test"), search_addon("down.test")];
    fake.set(
        "up.test",
        "catalog",
        "find",
        Reply::json(json!({"metas":[{"id":"custom:thin","type":"movie","name":"Thin"}]})),
    );
    fake.set(
        "up.test",
        "meta",
        "custom:thin",
        Reply::error(FailureKind::Offline),
    );
    fake.set(
        "down.test",
        "catalog",
        "find",
        Reply::error(FailureKind::Offline),
    );
    let events = client.search(&addons, "film").collect::<Vec<_>>().await;
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, ResourceEvent::Failed(_))),
        "{events:?}"
    );
    assert!(matches!(events.last(), Some(ResourceEvent::Fresh(items)) if items[0].name == "Thin"));
}

#[tokio::test(start_paused = true)]
async fn dropping_search_cancels_inflight_requests() {
    let fake = Fake::default();
    let client = client(&fake).await;
    fake.set(
        "slow.test",
        "catalog",
        "find",
        page("tt1", "Slow").delayed(100),
    );
    let stream = client.search(&[search_addon("slow.test")], "film");
    tokio::task::yield_now().await;
    assert_eq!(fake.active.load(Ordering::SeqCst), 1);
    drop(stream);
    tokio::task::yield_now().await;
    assert_eq!(fake.active.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn search_enriches_missing_names_and_delivers_cached_then_fresh_details_in_place() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let addons = [search_addon("search.test")];
    fake.set(
        "search.test",
        "meta",
        "custom:1",
        Reply::json(json!({"meta":movie("custom:1","Cached")})),
    );
    client
        .details(&addons, Kind::Movie, "custom:1", None)
        .collect::<Vec<_>>()
        .await;
    fake.set(
        "search.test",
        "catalog",
        "find",
        Reply::json(json!({"metas":[
            {"id":"custom:1","type":"movie","name":""},
            {"id":"custom:2","type":"movie","name":""},
            complete("custom:3", "Original")
        ]})),
    );
    let mut refreshed = movie("custom:1", "Fresh");
    refreshed["poster"] = json!("https://images.test/fresh.jpg");
    fake.set(
        "search.test",
        "meta",
        "custom:1",
        Reply::json(json!({"meta":refreshed})).delayed(3),
    );
    let started = tokio::time::Instant::now();
    let mut results = client.search(&addons, "film");
    assert!(
        matches!(results.next().await, Some(ResourceEvent::Fresh(items)) if items.len() == 1 && items[0].id == "custom:3")
    );
    assert!(
        matches!(results.next().await, Some(ResourceEvent::Fresh(items)) if items.len() == 2 && items[0].name == "Cached" && items[1].name == "Original")
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    let remaining = results.collect::<Vec<_>>().await;
    assert!(
        matches!(remaining.last(), Some(ResourceEvent::Fresh(items)) if items.len() == 2 && items[0].name == "Fresh" && items[0].poster.as_ref().unwrap().path() == "/fresh.jpg")
    );
}

#[tokio::test(start_paused = true)]
async fn search_with_no_capable_catalogs_is_empty_without_requests() {
    let fake = Fake::default();
    let client = client(&fake).await;
    assert_eq!(
        client
            .search(&[home_addon("no-search.test")], "film")
            .collect::<Vec<_>>()
            .await,
        [ResourceEvent::Fresh(vec![])]
    );
    assert!(fake.hosts().is_empty());
}

#[tokio::test(start_paused = true)]
async fn search_each_delivers_the_fastest_catalog_first() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let addons = [search_addon("slow.test"), search_addon("fast.test")];
    fake.set(
        "slow.test",
        "catalog",
        "find",
        page("tt1", "Slow").delayed(5),
    );
    fake.set(
        "fast.test",
        "catalog",
        "find",
        page("tt2", "Fast").delayed(1),
    );
    let mut stream = client.search_each(&addons, "film");
    let Some(ResourceEvent::Fresh(first)) = stream.next().await else {
        panic!("expected the fast catalog");
    };
    assert_eq!(first[0].name, "Fast");
    // The slow catalog is still running; the caller can stop here.
    assert_eq!(fake.active.load(Ordering::SeqCst), 1);
    let Some(ResourceEvent::Fresh(second)) = stream.next().await else {
        panic!("expected the slow catalog");
    };
    assert_eq!(second[0].name, "Slow");
    assert!(stream.next().await.is_none());
}

#[tokio::test(start_paused = true)]
async fn a_person_search_fetches_the_cast_a_complete_card_lacks() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let addons = [search_addon("search.test")];
    fake.set(
        "search.test",
        "catalog",
        "find",
        Reply::json(json!({"metas":[complete("custom:one", "Aftersun")]})),
    );
    let mut details = complete("custom:one", "Aftersun");
    details["cast"] = json!(["Paul Mescal"]);
    fake.set(
        "search.test",
        "meta",
        "custom:one",
        Reply::json(json!({"meta":details})),
    );
    let cast = |events: Vec<ResourceEvent<Vec<FilmDetails>>>| match events.last() {
        Some(ResourceEvent::Fresh(films)) => films[0].cast.clone(),
        other => panic!("{other:?}"),
    };
    let plain = client.search(&addons, "Paul Mescal").collect().await;
    assert!(cast(plain).is_empty());
    let person = client.search_person(&addons, "Paul Mescal").collect().await;
    assert_eq!(cast(person), ["Paul Mescal"]);
}

type Event = ResourceEvent<Vec<FilmDetails>>;

/// An addon searching films, shows and other kinds, so three requests go to each.
fn searches_all(host: &str) -> Descriptor {
    let catalogs = ["movie", "series", "other"]
        .map(|kind| json!({"id":kind,"type":kind,"extra":[{"name":"search","isRequired":true}]}));
    addon(host, host, json!(catalogs), json!(["meta"]), Value::Null)
}

/// `count` addons answering all three kinds after a second, except the `hung` ones, which never do.
fn searchable(fake: &Fake, count: usize, hung: &[usize]) -> Vec<Descriptor> {
    let addons = (0..count).map(|n| {
        let host = format!("a{n}.test");
        for kind in ["movie", "series", "other"] {
            let id = format!("custom:{n}-{kind}");
            let reply = Reply::json(json!({"metas":[complete(&id, &id)]}));
            fake.set(
                &host,
                "catalog",
                kind,
                reply.delayed(if hung.contains(&n) { 100 } else { 1 }),
            );
        }
        searches_all(&host)
    });
    addons.collect()
}

fn ids(event: Option<&Event>) -> Vec<&str> {
    match event {
        Some(ResourceEvent::Fresh(films)) => films.iter().map(|film| film.id.as_str()).collect(),
        other => panic!("expected results, got {other:?}"),
    }
}

/// Every event with the second it came in.
async fn timed(mut events: SearchStream) -> Vec<(u64, Event)> {
    let start = tokio::time::Instant::now();
    let mut seen = vec![];
    while let Some(event) = events.next().await {
        seen.push((start.elapsed().as_secs(), event));
    }
    seen
}

#[tokio::test(start_paused = true)]
async fn search_shows_the_first_answers_whatever_hangs() {
    for hung in [vec![], vec![0], vec![3], vec![0, 2], vec![0, 1, 2]] {
        let fake = Fake::default();
        let addons = searchable(&fake, 4, &hung);
        let client = client(&fake).await;
        let seen = timed(client.search(&addons, "film")).await;
        let last = seen.last().unwrap();
        assert_eq!(seen[0].0, 1, "hung {hung:?}");
        // Four catalogs of each kind, asked once each.
        assert_eq!(fake.hosts().len(), 12);
        let expected = (0..4)
            .filter(|n| !hung.contains(n))
            .flat_map(|n| ["movie", "series", "other"].map(|kind| format!("custom:{n}-{kind}")))
            .collect::<Vec<_>>();
        assert_eq!(ids(Some(&last.1)), expected);
    }
}

#[tokio::test(start_paused = true)]
async fn search_with_every_addon_hung_or_failed_says_so_once_at_the_end() {
    let fake = Fake::default();
    let addons = searchable(&fake, 4, &[0, 1, 2, 3]);
    let hung = timed(client(&fake).await.search(&addons, "film")).await;
    assert_eq!(hung, [(15, ResourceEvent::Failed(FailureKind::Timeout))]);

    // The kind reported is the last in account order, whenever each failed; offline outranks all.
    for (kinds, reported) in [
        (
            [FailureKind::Network, FailureKind::InvalidResponse],
            FailureKind::InvalidResponse,
        ),
        (
            [FailureKind::Offline, FailureKind::Network],
            FailureKind::Offline,
        ),
        (
            [FailureKind::Offline, FailureKind::Offline],
            FailureKind::Offline,
        ),
    ] {
        let fake = Fake::default();
        let addons = [search_addon("first.test"), search_addon("second.test")];
        for (host, kind, seconds) in [("first.test", kinds[0], 2), ("second.test", kinds[1], 1)] {
            fake.set(host, "catalog", "find", Reply::error(kind).delayed(seconds));
        }
        let seen = timed(client(&fake).await.search(&addons, "film")).await;
        assert_eq!(seen, [(2, ResourceEvent::Failed(reported))]);
    }
}

#[tokio::test(start_paused = true)]
async fn an_empty_or_failed_first_answer_waits_for_the_others() {
    let empty = || Reply::json(json!({"metas":[]}));
    let malformed = || Reply {
        delay: Duration::ZERO,
        value: Ok(b"<html>".to_vec()),
    };
    let unnamed = || Reply::json(json!({"metas":[{"id":"custom:x","type":"movie","name":""}]}));
    for first in [
        empty(),
        malformed(),
        unnamed(),
        Reply::error(FailureKind::Offline),
    ] {
        let fake = Fake::default();
        let addons = [search_addon("first.test"), search_addon("second.test")];
        fake.set("first.test", "catalog", "find", first);
        let film = Reply::json(json!({"metas":[complete("custom:late", "Late")]}));
        fake.set("second.test", "catalog", "find", film.delayed(5));
        let seen = timed(client(&fake).await.search(&addons, "film")).await;
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert_eq!(seen[0].0, 5);
        assert_eq!(ids(Some(&seen[0].1)), ["custom:late"]);
    }
    // Nothing anywhere is said once, when the last has answered.
    let fake = Fake::default();
    let addons = [search_addon("first.test"), search_addon("second.test")];
    fake.set("first.test", "catalog", "find", empty());
    fake.set("second.test", "catalog", "find", empty().delayed(5));
    let seen = timed(client(&fake).await.search(&addons, "film")).await;
    assert_eq!(seen, [(5, ResourceEvent::Fresh(vec![]))]);
}

#[tokio::test(start_paused = true)]
async fn late_answers_take_their_place_in_account_order() {
    let fake = Fake::default();
    let hosts = ["first.test", "second.test", "third.test"];
    let answer = |own: &str, host: &str| {
        Reply::json(json!({"metas":[complete("custom:shared", host), complete(own, host)]}))
    };
    fake.set(
        hosts[0],
        "catalog",
        "find",
        answer("custom:a", hosts[0]).delayed(3),
    );
    fake.set(
        hosts[1],
        "catalog",
        "find",
        answer("custom:b", hosts[1]).delayed(1),
    );
    fake.set(
        hosts[2],
        "catalog",
        "find",
        answer("custom:c", hosts[2]).delayed(2),
    );
    let seen = timed(client(&fake).await.search(&hosts.map(search_addon), "film")).await;
    let lists = seen
        .iter()
        .map(|(second, event)| (*second, ids(Some(event))))
        .collect::<Vec<_>>();
    assert_eq!(
        lists,
        [
            (1, vec!["custom:shared", "custom:b"]),
            (2, vec!["custom:shared", "custom:b", "custom:c"]),
            (3, vec!["custom:shared", "custom:a", "custom:b", "custom:c"]),
        ]
    );
    let ResourceEvent::Fresh(films) = &seen[2].1 else {
        unreachable!()
    };
    assert_eq!(films[0].name, "first.test", "the first addon's card wins");
}

/// A page of `count` cards needing details, which `host` has after a second.
fn thin_page(fake: &Fake, host: &str, count: usize) -> Reply {
    let metas = (0..count).map(|n| {
        let id = format!("custom:{host}-{n}");
        let details = Reply::json(json!({"meta":movie(&id, &id)}));
        fake.set(host, "meta", &id, details.delayed(1));
        json!({"id":id,"type":"movie","name":id})
    });
    Reply::json(json!({"metas":metas.collect::<Vec<_>>()}))
}

/// Which addon's cards were asked for details.
fn detailed(fake: &Fake, host: &str) -> usize {
    let calls = fake.calls.lock().unwrap();
    let of = format!("custom:{host}-");
    let ids = calls
        .iter()
        .filter(|(_, path)| path.resource == "meta" && path.id.starts_with(&of))
        .map(|(_, path)| path.id.as_str());
    ids.collect::<std::collections::HashSet<_>>().len()
}

#[tokio::test(start_paused = true)]
async fn details_wait_a_moment_for_the_other_catalogs() {
    let fake = Fake::default();
    let addons = [search_addon("first.test"), search_addon("second.test")];
    let first = thin_page(&fake, "first.test", 20).delayed(2);
    fake.set("first.test", "catalog", "find", first);
    let second = thin_page(&fake, "second.test", 20).delayed(1);
    fake.set("second.test", "catalog", "find", second);
    let seen = timed(client(&fake).await.search(&addons, "film")).await;
    assert_eq!(ids(seen.last().map(|(_, event)| event)).len(), 40);
    assert_eq!(detailed(&fake, "first.test"), 20);
    assert_eq!(
        detailed(&fake, "second.test"),
        0,
        "pushed out before the wait was up"
    );
}

#[tokio::test(start_paused = true)]
async fn a_hung_catalog_does_not_hold_details_back() {
    for (answers, extra) in [(false, 0), (true, 20)] {
        let fake = Fake::default();
        let addons = [search_addon("late.test"), search_addon("second.test")];
        let late = thin_page(&fake, "late.test", 20).delayed(if answers { 12 } else { 100 });
        fake.set("late.test", "catalog", "find", late);
        let second = thin_page(&fake, "second.test", 20).delayed(1);
        fake.set("second.test", "catalog", "find", second);
        let seen = timed(client(&fake).await.search(&addons, "film")).await;
        let filled = seen.iter().find(|(_, event)| {
            matches!(event, ResourceEvent::Fresh(films) if films.iter().all(|film| film.poster.is_some()))
        });
        assert!(filled.unwrap().0 <= 9, "{:?}", filled.unwrap().0);
        assert_eq!(detailed(&fake, "second.test"), 20);
        assert_eq!(detailed(&fake, "late.test"), extra);
        // The late addon's cards come first and are filled too; those they pushed down keep
        // what they were given.
        let ResourceEvent::Fresh(films) = &seen.last().unwrap().1 else {
            panic!("expected results");
        };
        assert_eq!(films.len(), 20 + extra);
        assert!(films.iter().all(|film| film.poster.is_some()));
        assert!(
            fake.maximum.load(Ordering::SeqCst) <= 5,
            "four details and the late catalog"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn fifty_addons_are_twelve_requests_and_dropping_the_search_cancels_them() {
    let fake = Fake::default();
    let addons = searchable(&fake, 50, &[1]);
    let client = client(&fake).await;
    let mut events = client.search(&addons, "film");
    let start = tokio::time::Instant::now();
    assert_eq!(ids(events.next().await.as_ref()).len(), 9);
    assert_eq!(start.elapsed().as_secs(), 1);
    assert_eq!(fake.hosts().len(), 12);
    assert_eq!(fake.active.load(Ordering::SeqCst), 3, "the hung addon's");
    drop(events);
    tokio::task::yield_now().await;
    assert_eq!(fake.active.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn search_each_is_not_held_up_by_four_hung_catalogs() {
    let fake = Fake::default();
    let addons = searchable(&fake, 4, &[0, 1]);
    let mut events = client(&fake).await.search_each(&addons, "film");
    let start = tokio::time::Instant::now();
    assert_eq!(ids(events.next().await.as_ref()).len(), 1);
    assert_eq!(start.elapsed().as_secs(), 1);
}
