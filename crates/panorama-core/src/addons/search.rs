use std::collections::HashSet;

use futures::{FutureExt, SinkExt, StreamExt, stream};
use stremio_core::types::addon::{ExtraValue, ResourcePath};

use super::{
    AddonClient, FailureKind, FilmDetails, Kind, RESOURCE_SECONDS, ResourceEvent, SearchStream,
    delivery, sanitize,
};
use crate::{store::Key, stremio::Descriptor};

impl AddonClient {
    /// The same catalogs [`Self::search`] asks, but each one's results as soon as it answers,
    /// unmerged and not enriched: for finding one known film without waiting on the slowest
    /// addon. Ends with `Failed` only when every catalog failed.
    pub fn search_each(&self, addons: &[Descriptor], query: &str) -> SearchStream {
        let client = self.for_request();
        let addons = addons.to_vec();
        let query = sanitize::text(query.trim(), 100);
        delivery(&self.runtime, move |mut sender| {
            async move {
                let extra = [ExtraValue {
                    name: "search".into(),
                    value: query.clone(),
                }];
                let plan = search_plan(&client, &addons, &extra);
                if query.is_empty() || plan.is_empty() {
                    let _ = sender.send(ResourceEvent::Fresh(vec![])).await;
                    return;
                }
                let requests = plan.into_iter().map(|(addon, path)| {
                    let client = client.clone();
                    async move {
                        client
                            .request(&addon, path, RESOURCE_SECONDS)
                            .await
                            .and_then(|response| sanitize::films(response, true))
                    }
                });
                let mut responses = stream::iter(requests).buffer_unordered(4);
                let mut failure = None;
                let mut answered = false;
                while let Some(response) = responses.next().await {
                    match response {
                        Ok(results) => {
                            answered = true;
                            if sender.send(ResourceEvent::Fresh(results)).await.is_err() {
                                return;
                            }
                        }
                        Err(kind) => failure = Some(kind),
                    }
                }
                if !answered {
                    let _ = sender
                        .send(ResourceEvent::Failed(
                            failure.unwrap_or(FailureKind::InvalidResponse),
                        ))
                        .await;
                }
            }
            .boxed()
        })
    }

    /// Searches up to four eligible movie catalogs, four of shows and four of other kinds
    /// concurrently, merging in account order. Enriches thin cards among the first 20 results, four at a time.
    /// Queries are trimmed and capped at 100 characters; empty queries do no I/O.
    pub fn search(&self, addons: &[Descriptor], query: &str) -> SearchStream {
        self.search_merged(addons, query, false)
    }

    /// [`Self::search`] for someone's name: cards that credit nobody in front of the camera are
    /// enriched too, since those credits decide whether a title is theirs.
    pub fn search_person(&self, addons: &[Descriptor], name: &str) -> SearchStream {
        self.search_merged(addons, name, true)
    }

    fn search_merged(&self, addons: &[Descriptor], query: &str, person: bool) -> SearchStream {
        let client = self.for_request();
        let addons = addons.to_vec();
        let query = sanitize::text(query.trim(), 100);
        delivery(&self.runtime, move |mut sender| {
            async move {
                if query.is_empty() {
                    let _ = sender.send(ResourceEvent::Fresh(vec![])).await;
                    return;
                }
                let extra = [ExtraValue {
                    name: "search".into(),
                    value: query,
                }];
                let plan = search_plan(&client, &addons, &extra);
                if plan.is_empty() {
                    let _ = sender.send(ResourceEvent::Fresh(vec![])).await;
                    return;
                }
                let requests = plan.into_iter().map(|(addon, path)| {
                    let client = client.clone();
                    async move {
                        client
                            .request(&addon, path, RESOURCE_SECONDS)
                            .await
                            .and_then(|response| sanitize::films(response, true))
                    }
                });
                let responses = stream::iter(requests).buffered(4).collect::<Vec<_>>().await;
                let mut seen = HashSet::new();
                let mut items = vec![];
                let mut failure = None;
                let mut successes = 0;
                for response in responses {
                    match response {
                        Ok(results) => {
                            successes += 1;
                            items.extend(
                                results
                                    .into_iter()
                                    .filter(|film| seen.insert(film.id.clone())),
                            );
                        }
                        Err(kind) => {
                            if failure != Some(FailureKind::Offline) {
                                failure = Some(kind);
                            }
                        }
                    }
                }
                if successes == 0 {
                    let _ = sender
                        .send(ResourceEvent::Failed(
                            failure.unwrap_or(FailureKind::InvalidResponse),
                        ))
                        .await;
                    return;
                }
                if sender
                    .send(ResourceEvent::Fresh(
                        items
                            .iter()
                            .filter(|film| !film.name.trim().is_empty())
                            .cloned()
                            .collect(),
                    ))
                    .await
                    .is_err()
                {
                    return;
                }
                let searched = items.clone();
                let thin = items
                    .iter()
                    .enumerate()
                    .filter(|(index, film)| {
                        (*index < 20 && thin(film)) || (person && uncredited(film))
                    })
                    .take(20)
                    .map(|(index, film)| (index, film.kind, film.id.clone()))
                    .collect::<Vec<_>>();
                let fill = thin.into_iter().map(|(index, kind, id)| {
                    client
                        .details(&addons, kind, &id, None)
                        .map(move |event| (index, event))
                });
                // Results are already out: a card that can't be filled keeps what it had, and
                // no late failure replaces the results.
                let mut fill = stream::iter(fill).flatten_unordered(4);
                while let Some((index, event)) = fill.next().await {
                    let (ResourceEvent::Fresh(details) | ResourceEvent::CacheHit(details)) = event
                    else {
                        continue;
                    };
                    // Fill from the card as searched, so fresh details replace cached ones.
                    let mut film = searched[index].clone();
                    fill_gaps(&mut film, details);
                    items[index] = film;
                    if sender
                        .send(ResourceEvent::Fresh(
                            items
                                .iter()
                                .filter(|film| !film.name.trim().is_empty())
                                .cloned()
                                .collect(),
                        ))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
            .boxed()
        })
    }
}

/// Whether a search card lacks what Home's cards show: title, artwork, credits or year.
fn thin(film: &FilmDetails) -> bool {
    film.name.trim().is_empty()
        || film.poster.is_none()
        || film.background.is_none()
        || film.director.is_empty()
        || film.origin_country.is_none()
        || film.release_info.is_none()
}

/// Whether a card names no cast and no crew.
fn uncredited(film: &FilmDetails) -> bool {
    film.cast.is_empty() && film.people.is_empty()
}

/// Copy into `film` only the fields it is missing, keeping what the search result had.
/// Called on the card as searched each time, so later details replace earlier ones.
fn fill_gaps(film: &mut FilmDetails, details: FilmDetails) {
    if film.name.trim().is_empty() {
        film.name = details.name;
    }
    film.poster = film.poster.take().or(details.poster);
    film.background = film.background.take().or(details.background);
    if film.director.is_empty() {
        film.director = details.director;
    }
    film.origin_country = film.origin_country.take().or(details.origin_country);
    film.release_info = film.release_info.take().or(details.release_info);
    film.released = film.released.take().or(details.released);
    if film.description.is_none() {
        film.description = details.description;
    }
    if film.cast.is_empty() {
        film.cast = details.cast;
    }
    if film.people.is_empty() {
        film.people = details.people;
    }
    if film.runtime.is_none() {
        film.runtime = details.runtime;
    }
    if film.genres.is_empty() {
        film.genres = details.genres;
    }
    if film.imdb_rating.is_none() {
        film.imdb_rating = details.imdb_rating;
    }
}

/// Up to four search-capable movie catalogs, four of shows and four of other kinds, in account
/// order. Each has its own budget so none crowds another out. Cinemeta's movie and
/// series top catalogs when nothing is installed.
fn search_plan(
    client: &AddonClient,
    addons: &[Descriptor],
    extra: &[ExtraValue],
) -> Vec<(super::Installation, ResourcePath)> {
    let mut plan = Vec::new();
    let (mut movies, mut shows, mut others) = (0, 0, 0);
    for addon in client.installations(addons) {
        for catalog in addon.descriptor.manifest.catalogs.iter().take(100) {
            let Some(kind) = Kind::parse(&catalog.r#type) else {
                continue;
            };
            let used = match kind {
                Kind::Movie => &mut movies,
                Kind::Series | Kind::Anime => &mut shows,
                Kind::Library | Kind::Other => &mut others,
            };
            if *used < 4
                && Key::typed_catalog(addon.key.as_str(), &catalog.r#type, &catalog.id).is_ok()
                && catalog.extra.iter().any(|prop| prop.name == "search")
                && catalog.is_extra_supported(extra)
            {
                *used += 1;
                plan.push((
                    addon.clone(),
                    ResourcePath::with_extra("catalog", kind.stremio(), &catalog.id, extra),
                ));
            }
        }
    }
    if addons.is_empty() {
        for kind in [Kind::Movie, Kind::Series] {
            plan.push((
                client.cinemeta(),
                ResourcePath::with_extra("catalog", kind.stremio(), "top", extra),
            ));
        }
    }
    plan
}

#[cfg(test)]
mod enrichment {
    use super::*;

    fn film(name: &str) -> FilmDetails {
        FilmDetails {
            id: "tt1".into(),
            kind: Kind::Movie,
            episodes: vec![],
            name: name.into(),
            release_info: None,
            released: None,
            runtime: None,
            genres: Vec::new(),
            description: None,
            director: Vec::new(),
            origin_country: None,
            original_name: None,
            cast: Vec::new(),
            people: vec![],
            poster: None,
            background: None,
            logo: None,
            imdb_rating: None,
            links: Vec::new(),
        }
    }

    #[test]
    fn details_fill_only_what_the_search_card_lacks() {
        let url = |path: &str| Some(url::Url::parse(&format!("https://img.test/{path}")).unwrap());
        let mut card = FilmDetails {
            poster: url("search-poster.jpg"),
            ..film("Aftersun")
        };
        assert!(thin(&card));
        let details = FilmDetails {
            poster: url("details-poster.jpg"),
            background: url("backdrop.jpg"),
            director: vec!["Charlotte Wells".into()],
            origin_country: Some("United Kingdom".into()),
            original_name: None,
            release_info: Some("2022".into()),
            released: None,
            ..film("Aftersun (2022)")
        };
        fill_gaps(&mut card, details);
        assert_eq!(card.name, "Aftersun");
        assert_eq!(card.poster, url("search-poster.jpg"));
        assert_eq!(card.background, url("backdrop.jpg"));
        assert_eq!(card.director, ["Charlotte Wells"]);
        assert!(!thin(&card));
    }
}
