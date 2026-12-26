use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::Duration,
};

use futures::{FutureExt, SinkExt, StreamExt, stream::FuturesUnordered};
use stremio_core::types::addon::{ExtraValue, ResourcePath};
use tokio::time::{Instant, sleep_until};

use super::{
    AddonClient, DetailsStream, FailureKind, FilmDetails, Kind, RESOURCE_SECONDS, ResourceEvent,
    SearchStream, delivery, sanitize,
};
use crate::{store::Key, stremio::Descriptor};

/// How long after the first results thin cards wait for the catalogs still silent, whose
/// answers can fill a card or push it out of the first 20. One that hangs holds details back
/// no longer than this; one that answers later costs up to 20 more requests.
const DETAILS_WAIT: Duration = Duration::from_secs(2);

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
                let mut responses = requests.collect::<FuturesUnordered<_>>();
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

    /// Searches up to four eligible movie catalogs, four of shows and four of other kinds, all at
    /// once. Each answer brings the results so far, merged in account order, so a later one can
    /// put cards before those already sent. An empty list, or `Failed` when no catalog answered,
    /// comes only once none is left to ask. Enriches thin cards among the first 20 results, eight
    /// at a time, when every catalog has answered or [`DETAILS_WAIT`] after the first results.
    /// The stream ends when nothing more can change.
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
                let mut answers = vec![None; plan.len()];
                let requests = plan.into_iter().enumerate().map(|(index, (addon, path))| {
                    let client = client.clone();
                    async move {
                        let answer = client
                            .request(&addon, path, RESOURCE_SECONDS)
                            .await
                            .and_then(|response| sanitize::films(response, true));
                        (index, answer)
                    }
                });
                let mut requests = requests.collect::<FuturesUnordered<_>>();
                let mut items = vec![];
                let mut sent = None;
                // Details by card, those asked for, and the cards whose turn is still to come.
                let mut details = HashMap::<Card, FilmDetails>::new();
                let mut asked = HashSet::<Card>::new();
                let mut thin = VecDeque::<Card>::new();
                let mut fills = FuturesUnordered::new();
                let mut enrich_at = None;
                loop {
                    let enriching = requests.is_empty()
                        || enrich_at.is_some_and(|at: Instant| at <= Instant::now());
                    while enriching
                        && fills.len() < 8
                        && let Some((kind, id)) = thin.pop_front()
                    {
                        let events = client.details(&addons, kind, &id, None);
                        asked.insert((kind, id.clone()));
                        fills.push(next_details((kind, id), events));
                    }
                    tokio::select! {
                        biased;
                        Some((index, answer)) = requests.next() => {
                            answers[index] = Some(answer);
                            // Those that came in together are shown together.
                            while let Some(Some((index, answer))) = requests.next().now_or_never() {
                                answers[index] = Some(answer);
                            }
                            items = merged(&answers);
                            thin = wanting(&items, person)
                                .filter(|card| !asked.contains(card))
                                .collect();
                            if !items.is_empty() {
                                enrich_at.get_or_insert_with(|| Instant::now() + DETAILS_WAIT);
                            }
                        }
                        // Results are already out: a card that can't be filled keeps what it
                        // had, and no late failure replaces the results.
                        Some((card, event, rest)) = fills.next() => {
                            let Some(event) = event else { continue };
                            fills.push(next_details(card.clone(), rest));
                            let (ResourceEvent::Fresh(found) | ResourceEvent::CacheHit(found)) = event
                            else {
                                continue;
                            };
                            details.insert(card, found);
                        }
                        () = sleep_until(enrich_at.unwrap_or_else(Instant::now)),
                            if !enriching && enrich_at.is_some() => continue,
                        else => return,
                    }
                    if requests.is_empty() && !answers.iter().flatten().any(Result::is_ok) {
                        let _ = sender.send(ResourceEvent::Failed(failure(&answers))).await;
                        return;
                    }
                    // Fill from the card as searched, so fresh details replace cached ones.
                    let films = items
                        .iter()
                        .map(|film: &FilmDetails| {
                            let mut film = film.clone();
                            if let Some(details) = details.get(&(film.kind, film.id.clone())) {
                                fill_gaps(&mut film, details.clone());
                            }
                            film
                        })
                        .filter(|film| !film.name.trim().is_empty())
                        .collect::<Vec<_>>();
                    // Nothing found yet is not nothing found while a catalog may still answer.
                    if (films.is_empty() && !requests.is_empty()) || sent.as_ref() == Some(&films) {
                        continue;
                    }
                    if sender.send(ResourceEvent::Fresh(films.clone())).await.is_err() {
                        return;
                    }
                    sent = Some(films);
                }
            }
            .boxed()
        })
    }
}

/// A card, by what its details are asked for with.
type Card = (Kind, String);

/// The next event of a card's details, and the rest of them.
async fn next_details(
    card: Card,
    mut events: DetailsStream,
) -> (Card, Option<ResourceEvent<FilmDetails>>, DetailsStream) {
    let event = events.next().await;
    (card, event, events)
}

/// What each catalog of the plan answered, in account order; `None` while it hasn't.
type Answers = [Option<Result<Vec<FilmDetails>, FailureKind>>];

/// The films found so far in account order, each where it is first listed.
fn merged(answers: &Answers) -> Vec<FilmDetails> {
    let mut seen = HashSet::new();
    let found = answers.iter().flatten().flatten().flatten();
    found
        .filter(|film| seen.insert(film.id.as_str()))
        .cloned()
        .collect()
}

/// Why no catalog answered: being offline before anything else.
fn failure(answers: &Answers) -> FailureKind {
    let kinds = || answers.iter().flatten().filter_map(|a| a.as_ref().err());
    kinds()
        .find(|kind| **kind == FailureKind::Offline)
        .or_else(|| kinds().next_back())
        .copied()
        .unwrap_or(FailureKind::InvalidResponse)
}

/// The cards details are asked for: thin ones among the first 20 and, for a person, those that
/// name nobody.
fn wanting(items: &[FilmDetails], person: bool) -> impl Iterator<Item = Card> {
    items
        .iter()
        .enumerate()
        .filter(move |(index, film)| (*index < 20 && thin(film)) || (person && uncredited(film)))
        .take(20)
        .map(|(_, film)| (film.kind, film.id.clone()))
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
