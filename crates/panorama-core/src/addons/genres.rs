//! Browsing by genre: what the installed catalogs can filter by, and a filtered page.
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

use futures::{FutureExt, SinkExt};
use stremio_core::types::addon::{ExtraValue, ManifestCatalog, ResourcePath};

use super::{
    AddonClient, CatalogRef, CatalogStream, FailureKind, FilmDetails, Installation, Kind, Page,
    RESOURCE_SECONDS, ResourceEvent, catalog::page, delivery, merge_credits, sanitize,
};
use crate::{store::Key, stremio::Descriptor};

/// Genres Cinemeta files its catalogs under, for when no installed catalog offers any.
const CINEMETA: [&str; 19] = [
    "Action",
    "Adventure",
    "Animation",
    "Biography",
    "Comedy",
    "Crime",
    "Documentary",
    "Drama",
    "Family",
    "Fantasy",
    "History",
    "Horror",
    "Mystery",
    "Romance",
    "Sci-Fi",
    "Sport",
    "Thriller",
    "War",
    "Western",
];
/// Other names that mark an addon's `genre` options as genres. Addons also put years,
/// languages and "Day / Week" in that field.
const ALSO: [&str; 16] = [
    "music",
    "musical",
    "kids",
    "news",
    "reality",
    "soap",
    "supernatural",
    "mecha",
    "sliceoflife",
    "psychological",
    "martialarts",
    "filmnoir",
    "short",
    "superhero",
    "anime",
    "actionadventure",
];
const GENRES: usize = 60;
/// Saved pages read, and films kept from them, to list who made what.
const SAVED_PAGES: usize = 400;
const SAVED_FILMS: usize = 4000;

/// The first [`SAVED_FILMS`] titles of `films`, each with the credits of every listing of it.
fn once_each(films: impl Iterator<Item = FilmDetails>) -> Vec<FilmDetails> {
    let mut places = HashMap::new();
    let mut kept: Vec<Cow<FilmDetails>> = vec![];
    for film in films {
        match places.get(&(film.kind, film.id.clone())) {
            Some(&at) => merge_credits(&mut kept[at], &film),
            None if kept.len() < SAVED_FILMS => {
                places.insert((film.kind, film.id.clone()), kept.len());
                kept.push(Cow::Owned(film));
            }
            None => {}
        }
    }
    kept.into_iter().map(Cow::into_owned).collect()
}

/// One catalog that can be browsed, and the genres it filters by.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GenreCatalog {
    pub catalog: CatalogRef,
    /// Display name of the addon it belongs to.
    pub addon_name: String,
    /// Genres as this addon spells them; empty when it can't filter.
    pub genres: Vec<String>,
    /// Whether it answers without a genre.
    pub unfiltered: bool,
}

impl GenreCatalog {
    /// This addon's own spelling of `genre`.
    pub fn spelling(&self, genre: &str) -> Option<&str> {
        let wanted = genre_key(genre);
        self.genres
            .iter()
            .find(|offered| genre_key(offered) == wanted)
            .map(String::as_str)
    }

    /// Whether it can answer for `genre`, or for everything when there is none.
    pub fn answers(&self, genre: Option<&str>) -> bool {
        genre.map_or(self.unfiltered, |genre| self.spelling(genre).is_some())
    }
}

/// What the installed addons can be browsed by.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Genres {
    /// Every genre on offer, sorted, each under one spelling.
    pub names: Vec<String>,
    /// The film and series catalogs behind them, in account order.
    pub catalogs: Vec<GenreCatalog>,
}

/// One key for the spellings of a genre: "Science Fiction", "Sci-Fi" and "SciFi" are one.
pub fn genre_key(name: &str) -> String {
    let folded = crate::credits::fold_name(name);
    match folded.as_str() {
        "sciencefiction" => "scifi".into(),
        "sports" => "sport".into(),
        "biopic" => "biography".into(),
        "historical" => "history".into(),
        "romantic" => "romance".into(),
        _ => folded,
    }
}

fn known(name: &str) -> bool {
    let key = genre_key(name);
    ALSO.contains(&key.as_str()) || CINEMETA.iter().any(|genre| genre_key(genre) == key)
}

/// The genres a catalog declares, without the other things addons list there.
fn declared(catalog: &ManifestCatalog) -> Vec<String> {
    let mut seen = HashSet::new();
    let options = catalog
        .extra
        .iter()
        .find(|extra| extra.name == "genre")
        .map(|extra| extra.options.clone())
        .unwrap_or_default()
        .into_iter()
        .take(200)
        .filter(|name| {
            let key = genre_key(name);
            name.chars().count() <= 40
                && !name.chars().any(char::is_control)
                && key.chars().any(char::is_alphabetic)
                && !matches!(key.as_str(), "none" | "all" | "any" | "default")
                && seen.insert(key)
        })
        .collect::<Vec<_>>();
    let recognised = options.iter().filter(|name| known(name)).count();
    if recognised >= 3 || (recognised > 0 && recognised * 2 >= options.len()) {
        options
    } else {
        vec![]
    }
}

impl AddonClient {
    /// The genres installed film and series catalogs filter by, and those catalogs. Cinemeta
    /// stands in when none offers a genre, as it does for an empty installation list.
    pub fn catalog_genres(&self, addons: &[Descriptor]) -> Genres {
        let mut catalogs = self
            .genre_plan(addons)
            .into_iter()
            .map(|(_, catalog)| catalog)
            .collect::<Vec<_>>();
        if catalogs.iter().all(|catalog| catalog.genres.is_empty()) {
            catalogs.extend(
                self.cinemeta_genres()
                    .into_iter()
                    .map(|(_, catalog)| catalog),
            );
        }
        let mut seen = HashSet::new();
        let mut names = catalogs
            .iter()
            .flat_map(|catalog| &catalog.genres)
            .filter(|name| seen.insert(genre_key(name)))
            .map(|name| name.trim().to_owned())
            .take(GENRES)
            .collect::<Vec<_>>();
        names.sort_by_key(|name| genre_key(name));
        Genres { names, catalogs }
    }

    fn genre_plan(&self, addons: &[Descriptor]) -> Vec<(Installation, GenreCatalog)> {
        let mut plan = vec![];
        for addon in self.installations(addons) {
            for catalog in addon.descriptor.manifest.catalogs.iter().take(100) {
                let Some(kind @ (Kind::Movie | Kind::Series)) = Kind::parse(&catalog.r#type) else {
                    continue;
                };
                if Key::typed_catalog(addon.key.as_str(), &catalog.r#type, &catalog.id).is_err() {
                    continue;
                }
                let required = catalog
                    .extra
                    .iter()
                    .filter(|extra| extra.is_required)
                    .map(|extra| extra.name.clone())
                    .collect::<Vec<_>>();
                if required.iter().any(|name| name != "genre") {
                    continue;
                }
                let unfiltered = required.is_empty();
                let genres = declared(catalog);
                if genres.is_empty() && !unfiltered {
                    continue;
                }
                plan.push((
                    addon.clone(),
                    GenreCatalog {
                        catalog: CatalogRef {
                            addon: addon.key.clone(),
                            catalog_id: catalog.id.clone(),
                            name: sanitize::text(
                                catalog.name.as_deref().unwrap_or(&catalog.id),
                                300,
                            ),
                            kind,
                        },
                        addon_name: sanitize::text(&addon.descriptor.manifest.name, 100),
                        genres,
                        unfiltered,
                    },
                ));
            }
        }
        plan
    }

    fn cinemeta_genres(&self) -> Vec<(Installation, GenreCatalog)> {
        [Kind::Movie, Kind::Series]
            .map(|kind| {
                let addon = self.cinemeta();
                let catalog = GenreCatalog {
                    catalog: CatalogRef {
                        addon: addon.key.clone(),
                        catalog_id: "top".into(),
                        name: "Popular".into(),
                        kind,
                    },
                    addon_name: "Cinemeta".into(),
                    genres: CINEMETA.map(str::to_owned).to_vec(),
                    unfiltered: true,
                };
                (addon, catalog)
            })
            .into()
    }

    /// Every film on the pages already saved for these addons' catalogs, once each; nothing is
    /// asked of the network. For finding who made what.
    pub async fn cached_films(&self, addons: &[Descriptor]) -> Vec<FilmDetails> {
        let keys =
            self.genre_plan(addons)
                .into_iter()
                .chain(self.cinemeta_genres())
                .flat_map(|(_, offered)| {
                    let CatalogRef {
                        addon,
                        catalog_id,
                        kind,
                        ..
                    } = offered.catalog;
                    let kind = kind.stremio();
                    let whole = Key::typed_catalog(addon.as_str(), kind, &catalog_id);
                    std::iter::once(whole)
                        .chain(offered.genres.iter().map(|genre| {
                            Key::genre_catalog(addon.as_str(), kind, &catalog_id, genre)
                        }))
                        .collect::<Vec<_>>()
                })
                .flatten()
                .take(SAVED_PAGES)
                .collect::<Vec<_>>();
        let store = std::sync::Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || {
            let pages = keys
                .iter()
                .filter_map(|key| store.get(key).ok().flatten())
                .filter_map(|bytes| serde_json::from_slice::<Page>(&bytes).ok());
            once_each(pages.flat_map(|page| page.items))
        })
        .await
        .unwrap_or_default()
    }

    /// One catalog's page for `genre`, or its whole list for none, from `skip` on. The first
    /// page is delivered from the cache before the addon is asked, and saved when it answers.
    pub fn catalog_genre(
        &self,
        addons: &[Descriptor],
        catalog: &CatalogRef,
        genre: Option<&str>,
        skip: usize,
    ) -> CatalogStream {
        let client = self.for_request();
        let source = self
            .genre_plan(addons)
            .into_iter()
            .chain(self.cinemeta_genres())
            .find(|(_, offered)| {
                offered.catalog.addon == catalog.addon
                    && offered.catalog.catalog_id == catalog.catalog_id
                    && offered.catalog.kind == catalog.kind
                    && offered.answers(genre)
            })
            .map(|(addon, offered)| {
                let genre = genre.and_then(|genre| offered.spelling(genre).map(str::to_owned));
                (addon, offered.catalog, genre)
            });
        delivery(&self.runtime, move |mut sender| {
            async move {
                let Some((addon, catalog, genre)) = source.filter(|_| skip <= 100_000) else {
                    let _ = sender
                        .send(ResourceEvent::Failed(FailureKind::InvalidInput))
                        .await;
                    return;
                };
                let kind = catalog.kind.stremio();
                let key = match &genre {
                    Some(genre) => {
                        Key::genre_catalog(addon.key.as_str(), kind, &catalog.catalog_id, genre)
                    }
                    None => Key::typed_catalog(addon.key.as_str(), kind, &catalog.catalog_id),
                }
                .ok()
                .filter(|_| skip == 0);
                if let Some(key) = &key
                    && let Ok(Some(cached)) = client.read::<Page>(key.clone()).await
                    && cached.catalog.addon == catalog.addon
                    && cached.catalog.catalog_id == catalog.catalog_id
                    && !cached.items.is_empty()
                    && sender.send(ResourceEvent::CacheHit(cached)).await.is_err()
                {
                    return;
                }
                let mut extra = vec![];
                if let Some(genre) = genre {
                    extra.push(ExtraValue {
                        name: "genre".into(),
                        value: genre,
                    });
                }
                if skip > 0 {
                    extra.push(ExtraValue {
                        name: "skip".into(),
                        value: skip.to_string(),
                    });
                }
                let path = ResourcePath::with_extra("catalog", kind, &catalog.catalog_id, &extra);
                let result = client
                    .request(&addon, path, RESOURCE_SECONDS)
                    .await
                    .and_then(|response| page(response, &addon, catalog, skip));
                let event = match result {
                    Ok(page) => {
                        // An empty page replaces the saved one, or it would come back offline.
                        if let Some(key) = key {
                            // The page is still good when it can't be saved.
                            let _ = client.write(key, &page).await;
                        }
                        ResourceEvent::Fresh(page)
                    }
                    Err(kind) => ResourceEvent::Failed(kind),
                };
                let _ = sender.send(event).await;
            }
            .boxed()
        })
    }
}
