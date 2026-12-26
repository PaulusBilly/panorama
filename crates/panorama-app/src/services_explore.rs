use super::*;
use panorama_core::{
    addons::Genres,
    store::{Entry, Key},
    tmdb::{FoundPerson, PersonProfile, TmdbError},
};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, PoisonError, Weak},
    time::Duration,
};

/// How long opening a film found on TMDB waits for the id addons know it by.
const ID_DEADLINE: Duration = Duration::from_secs(4);
/// How long a saved TMDB person page stands before TMDB is asked again.
const PERSON_TTL_MS: i64 = 14 * 24 * 60 * 60 * 1000;

/// The saved answer about a person, while it is recent enough to show.
fn saved_person(entry: Entry, now: i64) -> Option<Option<PersonProfile>> {
    (now.saturating_sub(entry.updated_at) < PERSON_TTL_MS)
        .then(|| serde_json::from_slice(&entry.value).ok())
        .flatten()
}

impl Services {
    /// What the installed catalogs can be browsed by. Reads their manifests only.
    pub fn genres(&self, addons: &[Descriptor]) -> Genres {
        self.addons
            .as_ref()
            .map_or_else(crate::fixtures::genres, |client| {
                client.catalog_genres(addons)
            })
    }

    /// A page of each catalog in `picks` from its offset on, filtered to `genre`, all asked at
    /// once. Each event says which pick it answers.
    #[allow(clippy::type_complexity)]
    pub fn browse(
        self: &Arc<Self>,
        addons: Arc<[Descriptor]>,
        picks: Vec<(CatalogRef, usize)>,
        genre: Option<String>,
    ) -> (
        Job<()>,
        mpsc::UnboundedReceiver<(usize, ResourceEvent<CatalogPage>)>,
    ) {
        let (sender, receiver) = mpsc::unbounded();
        let services = self.clone();
        let job = self.runtime.spawn(async move {
            let Some(client) = &services.addons else {
                for (index, (catalog, _)) in picks.into_iter().enumerate() {
                    let films = fixture_page(&catalog, genre.as_deref());
                    let _ = sender.unbounded_send((index, ResourceEvent::Fresh(films)));
                }
                return;
            };
            let pages = picks.iter().enumerate().map(|(index, (catalog, skip))| {
                client
                    .catalog_genre(&addons, catalog, genre.as_deref(), *skip)
                    .map(move |event| (index, event))
            });
            let mut pages = futures::stream::select_all(pages.map(StreamExt::boxed));
            while let Some((index, event)) = pages.next().await {
                let page = |page: panorama_core::addons::Page| CatalogPage {
                    films: page.items.into(),
                    source: Some(page.catalog),
                    skip: page.next_skip,
                    has_more: page.has_more,
                };
                let event = match event {
                    ResourceEvent::CacheHit(found) => ResourceEvent::CacheHit(page(found)),
                    ResourceEvent::Fresh(found) => ResourceEvent::Fresh(page(found)),
                    ResourceEvent::Failed(kind) => ResourceEvent::Failed(kind),
                };
                if sender.unbounded_send((index, event)).is_err() {
                    break;
                }
            }
        });
        (Job(job), receiver)
    }

    /// Films already on this computer: opened lately, then every saved catalog page.
    pub fn known_films(self: &Arc<Self>, addons: Arc<[Descriptor]>) -> Job<Vec<FilmDetails>> {
        let services = self.clone();
        Job(self.runtime.spawn(async move {
            let Some(client) = &services.addons else {
                return crate::fixtures::explore_films();
            };
            let recent = services.clone();
            let mut films = tokio::task::spawn_blocking(move || recent.recent_films())
                .await
                .unwrap_or_default();
            films.extend(client.cached_films(&addons).await);
            films
        }))
    }

    /// TMDB's page for the person called `name`, kept in the local store: `Some(None)` when TMDB
    /// knows nobody by that name, `None` when it could not be asked.
    pub fn person(
        self: &Arc<Self>,
        priority: Priority,
        name: String,
    ) -> Job<Option<Option<PersonProfile>>> {
        let services = self.clone();
        let class = self.network.class(priority);
        Job(self.runtime.spawn(async move {
            let Some(tmdb) = services.tmdb.as_ref() else {
                return services
                    .addons
                    .is_none()
                    .then(|| crate::fixtures::person(&name));
            };
            let key = Key::tmdb_person(&name).ok()?;
            // A person's page asks twice at once, for the portrait and for the films: the second
            // waits here and finds the first one's answer saved.
            let turn = person_turn(&name);
            let _turn = turn.lock().await;
            let stored = services.clone();
            let (saved, access) = tokio::task::spawn_blocking(move || {
                let saved = stored
                    .store
                    .as_ref()
                    .and_then(|store| store.get_entry(&key).ok().flatten())
                    .and_then(|entry| saved_person(entry, now_ms()));
                (saved, stored.tmdb_access())
            })
            .await
            .ok()?;
            if saved.is_some() {
                return saved;
            }
            let found = tmdb.at(class).person(&access, &name).await.ok()?;
            let (kept, stored) = (serde_json::to_vec(&found), services.clone());
            let _ = tokio::task::spawn_blocking(move || {
                if let (Some(store), Ok(key), Ok(bytes)) =
                    (&stored.store, Key::tmdb_person(&name), kept)
                {
                    let _ = store.set(&key, &bytes);
                }
            })
            .await;
            Some(found)
        }))
    }

    /// Everyone on TMDB whose name matches `query`; `None` when it could not be asked.
    pub fn people(self: &Arc<Self>, query: String) -> Job<Option<Vec<FoundPerson>>> {
        let services = self.clone();
        let class = self.network.class(Priority::Visible);
        Job(self.runtime.spawn(async move {
            let Some(tmdb) = services.tmdb.as_ref() else {
                let fixtures = services.addons.is_none();
                return fixtures.then(|| crate::fixtures::found_people(&query));
            };
            let access = services.tmdb_access();
            tmdb.at(class).people(&access, &query).await.ok()
        }))
    }

    /// The IMDb id of a TMDB title: `Ok(None)` when it has none, an error when TMDB could not
    /// be asked or was slow to say.
    pub fn imdb_id(
        self: &Arc<Self>,
        kind: Kind,
        tmdb_id: u64,
    ) -> Job<Result<Option<String>, TmdbError>> {
        let services = self.clone();
        let class = self.network.class(Priority::Visible);
        Job(self.runtime.spawn(async move {
            let tmdb = services.tmdb.as_ref().ok_or(TmdbError::Network)?.at(class);
            let stored = services.clone();
            let access = tokio::task::spawn_blocking(move || stored.tmdb_access())
                .await
                .map_err(|_| TmdbError::Network)?;
            tokio::time::timeout(ID_DEADLINE, tmdb.imdb_id(&access, kind, tmdb_id))
                .await
                .map_err(|_| TmdbError::Network)?
        }))
    }
}

type Turns = HashMap<String, Weak<tokio::sync::Mutex<()>>>;

/// Held while someone is looked up, so nobody is looked up twice at once.
fn person_turn(name: &str) -> Arc<tokio::sync::Mutex<()>> {
    static TURNS: LazyLock<Mutex<Turns>> = LazyLock::new(Mutex::default);
    let mut turns = TURNS.lock().unwrap_or_else(PoisonError::into_inner);
    turns.retain(|_, turn| turn.strong_count() > 0);
    if let Some(turn) = turns.get(name).and_then(Weak::upgrade) {
        return turn;
    }
    let turn = Arc::default();
    turns.insert(name.to_owned(), Arc::downgrade(&turn));
    turn
}

fn fixture_page(catalog: &CatalogRef, genre: Option<&str>) -> CatalogPage {
    use panorama_core::addons::genre_key;
    let wanted = genre.map(genre_key);
    CatalogPage {
        films: crate::fixtures::explore_films()
            .into_iter()
            .filter(|film| film.kind == catalog.kind)
            .filter(|film| {
                wanted.as_ref().is_none_or(|wanted| {
                    film.genres.iter().any(|genre| genre_key(genre) == *wanted)
                })
            })
            .collect(),
        source: Some(catalog.clone()),
        skip: 0,
        has_more: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_person_is_looked_up_once_at_a_time() {
        let first = person_turn("Agnès Varda");
        assert!(Arc::ptr_eq(&first, &person_turn("Agnès Varda")));
        assert!(!Arc::ptr_eq(&first, &person_turn("Wim Wenders")));
    }

    #[test]
    fn a_saved_person_expires_after_two_weeks() {
        let entry = || Entry {
            value: b"null".to_vec(),
            updated_at: 1_000,
        };
        assert_eq!(saved_person(entry(), 1_000), Some(None));
        assert_eq!(saved_person(entry(), 999 + PERSON_TTL_MS), Some(None));
        assert_eq!(saved_person(entry(), 1_000 + PERSON_TTL_MS), None);
    }
}
