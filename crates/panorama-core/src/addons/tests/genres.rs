use super::*;

fn genre(options: &[&str], required: bool) -> Value {
    json!({"name": "genre", "options": options, "isRequired": required})
}

fn browsing() -> Descriptor {
    addon(
        "genres.test",
        "genres",
        json!([
            {"id":"top","type":"movie","name":"Popular",
             "extra":[genre(&["Drama","Science Fiction","Action"], false),{"name":"skip"}]},
            {"id":"top","type":"series","name":"Popular",
             "extra":[genre(&["Sci-Fi","Drama","Comedy"], false)]},
            {"id":"year","type":"movie","name":"New","extra":[genre(&["2024","2023"], true)]},
            {"id":"trending","type":"movie","name":"Trending","extra":[genre(&["Day","Week"], false)]},
            {"id":"by-genre","type":"movie","name":"Best","extra":[genre(&["None","Drama"], true)]},
            {"id":"find","type":"movie","extra":[{"name":"search","isRequired":true}]},
            {"id":"live","type":"tv","extra":[genre(&["Drama"], false)]},
        ]),
        json!(["catalog"]),
        Value::Null,
    )
}

#[tokio::test(start_paused = true)]
async fn genres_are_merged_sorted_and_free_of_years() {
    let client = client(&Fake::default()).await;
    let found = client.catalog_genres(&[browsing()]);
    assert_eq!(
        found.names,
        ["Action", "Comedy", "Drama", "Science Fiction"]
    );
    let listed = found
        .catalogs
        .iter()
        .map(|c| (c.catalog.catalog_id.as_str(), c.genres.len(), c.unfiltered))
        .collect::<Vec<_>>();
    assert_eq!(
        listed,
        [
            ("top", 3, true),
            ("top", 3, true),
            ("trending", 0, true),
            ("by-genre", 1, false)
        ]
    );
    assert_eq!(
        found.catalogs[1].spelling("Science Fiction"),
        Some("Sci-Fi")
    );
    assert!(!found.catalogs[3].answers(None));
}

#[tokio::test(start_paused = true)]
async fn cinemeta_stands_in_when_nothing_offers_a_genre() {
    let client = client(&Fake::default()).await;
    let signed_out = client.catalog_genres(&[]);
    assert_eq!(signed_out.catalogs.len(), 2);
    assert!(signed_out.names.contains(&"Drama".into()));
    let plain = client.catalog_genres(&[home_addon("plain.test")]);
    assert_eq!(plain.catalogs.len(), 3);
    assert_eq!(plain.names, signed_out.names);
}

#[tokio::test(start_paused = true)]
async fn a_genre_page_is_asked_in_the_addons_spelling_and_cached_apart() {
    let fake = Fake::default();
    let addons = [browsing()];
    fake.set("genres.test", "catalog", "top", page("tt1", "Dune"));
    let client = client(&fake).await;
    let found = client.catalog_genres(&addons);
    let (films, shows) = (&found.catalogs[0].catalog, &found.catalogs[1].catalog);
    let events = client
        .catalog_genre(&addons, shows, Some("Science Fiction"), 0)
        .collect::<Vec<_>>()
        .await;
    assert_eq!(fresh_page(&events).items[0].name, "Dune");
    {
        let calls = fake.calls.lock().unwrap();
        let path = &calls[0].1;
        assert_eq!(path.r#type, "series");
        assert_eq!(
            (path.extra[0].name.as_str(), path.extra[0].value.as_str()),
            ("genre", "Sci-Fi")
        );
    }
    assert_eq!(client.cached_films(&addons).await[0].name, "Dune");
    assert!(client.cached_films(&[]).await.is_empty());
    fake.set(
        "genres.test",
        "catalog",
        "top",
        Reply::error(FailureKind::Offline),
    );
    let again = client
        .catalog_genre(&addons, shows, Some("Sci-Fi"), 0)
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(again[0], ResourceEvent::CacheHit(_)));
    assert_eq!(again[1], ResourceEvent::Failed(FailureKind::Offline));
    for (catalog, genre) in [
        (shows, Some("Drama")),
        (shows, None),
        (films, Some("Sci-Fi")),
    ] {
        let other = client
            .catalog_genre(&addons, catalog, genre, 0)
            .collect::<Vec<_>>()
            .await;
        assert_eq!(other, [ResourceEvent::Failed(FailureKind::Offline)]);
    }
    let unknown = client
        .catalog_genre(&addons, films, Some("Western"), 0)
        .collect::<Vec<_>>()
        .await;
    assert_eq!(unknown, [ResourceEvent::Failed(FailureKind::InvalidInput)]);
}

#[tokio::test(start_paused = true)]
async fn a_later_genre_page_skips_and_leaves_the_cache_alone() {
    let fake = Fake::default();
    let addons = [browsing()];
    fake.set("genres.test", "catalog", "top", page("tt9", "Later"));
    let client = client(&fake).await;
    let films = client.catalog_genres(&addons).catalogs[0].catalog.clone();
    let later = client
        .catalog_genre(&addons, &films, Some("Drama"), 50)
        .collect::<Vec<_>>()
        .await;
    assert_eq!(fresh_page(&later).next_skip, 51);
    let extra = fake.calls.lock().unwrap()[0].1.extra.clone();
    assert_eq!(extra[1].value, "50");
    fake.set(
        "genres.test",
        "catalog",
        "top",
        Reply::error(FailureKind::Offline),
    );
    let first = client
        .catalog_genre(&addons, &films, Some("Drama"), 0)
        .collect::<Vec<_>>()
        .await;
    assert_eq!(first, [ResourceEvent::Failed(FailureKind::Offline)]);
}

#[tokio::test(start_paused = true)]
async fn a_saved_film_keeps_the_credits_of_every_listing() {
    let fake = Fake::default();
    let addons = [browsing()];
    fake.set("genres.test", "catalog", "top", page("tt1", "Dune"));
    let client = client(&fake).await;
    let films = client.catalog_genres(&addons).catalogs[0].catalog.clone();
    // The whole catalog is read back before its genres, and its listing is the sparse one.
    client
        .catalog_genre(&addons, &films, None, 0)
        .collect::<Vec<_>>()
        .await;
    let mut rich = movie("tt1", "Dune");
    rich["director"] = json!(["Denis Villeneuve"]);
    rich["links"] =
        json!([{"name": "Zendaya", "category": "Cast", "url": "https://people.test/actor"}]);
    fake.set(
        "genres.test",
        "catalog",
        "top",
        Reply::json(json!({"metas":[rich]})),
    );
    client
        .catalog_genre(&addons, &films, Some("Drama"), 0)
        .collect::<Vec<_>>()
        .await;
    let saved = client.cached_films(&addons).await;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].director, ["Denis Villeneuve"]);
    assert_eq!(saved[0].cast, ["Zendaya"]);
}

#[tokio::test(start_paused = true)]
async fn an_empty_first_page_replaces_the_saved_one() {
    let fake = Fake::default();
    let addons = [browsing()];
    fake.set("genres.test", "catalog", "top", page("tt1", "Dune"));
    let client = client(&fake).await;
    let films = client.catalog_genres(&addons).catalogs[0].catalog.clone();
    let ask = || {
        client
            .catalog_genre(&addons, &films, Some("Drama"), 0)
            .collect::<Vec<_>>()
    };
    ask().await;
    fake.set(
        "genres.test",
        "catalog",
        "top",
        Reply::json(json!({"metas":[]})),
    );
    assert!(fresh_page(&ask().await).items.is_empty());
    fake.set(
        "genres.test",
        "catalog",
        "top",
        Reply::error(FailureKind::Offline),
    );
    assert_eq!(ask().await, [ResourceEvent::Failed(FailureKind::Offline)]);
    assert!(client.cached_films(&addons).await.is_empty());
}
