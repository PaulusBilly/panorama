use super::*;
use panorama_core::{addons::Genres, store::Key, tmdb::PersonProfile, tmdb::TmdbAccess};
use std::time::Duration;

/// How long opening a film found on TMDB waits for the id addons know it by.
const ID_DEADLINE: Duration = Duration::from_secs(4);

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
    /// knows nobody by that name, `None` when it could not be asked. It takes the user's own
    /// key: the shared one answers for titles only.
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
            let stored = services.clone();
            let (saved, access) = tokio::task::spawn_blocking(move || {
                let saved = stored
                    .store
                    .as_ref()
                    .and_then(|store| store.get(&key).ok().flatten())
                    .and_then(|bytes| serde_json::from_slice(&bytes).ok());
                (saved, stored.tmdb_access())
            })
            .await
            .ok()?;
            if saved.is_some() {
                return saved;
            }
            if access == TmdbAccess::Shared {
                return None;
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

    /// The IMDb id of a TMDB title; `None` when it has none or TMDB is slow to say.
    pub fn imdb_id(self: &Arc<Self>, kind: Kind, tmdb_id: u64) -> Job<Option<String>> {
        let services = self.clone();
        let class = self.network.class(Priority::Visible);
        Job(self.runtime.spawn(async move {
            let tmdb = services.tmdb.as_ref()?.at(class);
            let stored = services.clone();
            let access = tokio::task::spawn_blocking(move || stored.tmdb_access())
                .await
                .ok()?;
            tokio::time::timeout(ID_DEADLINE, tmdb.imdb_id(&access, kind, tmdb_id))
                .await
                .ok()?
                .ok()?
        }))
    }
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
