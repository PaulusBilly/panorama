//! Someone's films, for Explore's directors and a person's page: the ones already on this
//! computer, what the addons find under their name, and TMDB's credits when there is a key.
use crate::{app_state::AppState, routes::festival::release_year};
use futures::StreamExt;
use gpui::{Context, Entity, Subscription, Task, Window};
use panorama_core::{
    addons::{FilmDetails, Kind, ResourceEvent},
    credits::fold_name,
    net::Priority,
    stremio::Descriptor,
    tmdb::PersonProfile,
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex},
};
use url::Url;

/// A director with films to show.
#[derive(Clone, Debug, PartialEq)]
pub struct Director {
    pub name: String,
    pub titles: usize,
    /// A photo an addon sent with one of their films.
    pub photo: Option<Url>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DirectorSort {
    #[default]
    Titles,
    Name,
}

/// Everyone who directed one of `films`, each film counted once however many addons list it.
pub fn directors(films: &[FilmDetails], sort: DirectorSort) -> Vec<Director> {
    let mut places: HashMap<String, usize> = HashMap::new();
    let mut found: Vec<Director> = vec![];
    for film in distinct(films) {
        for name in &film.director {
            let key = fold_name(name);
            if key.is_empty() {
                continue;
            }
            let photo = film
                .people
                .iter()
                .find(|person| fold_name(&person.name) == key)
                .and_then(|person| person.photo.clone());
            let place = *places.entry(key).or_insert_with(|| {
                found.push(Director {
                    name: name.trim().to_owned(),
                    titles: 0,
                    photo: None,
                });
                found.len() - 1
            });
            found[place].titles += 1;
            found[place].photo = found[place].photo.take().or(photo);
        }
    }
    found.sort_by_cached_key(|director| {
        let first = match sort {
            DirectorSort::Titles => usize::MAX - director.titles,
            DirectorSort::Name => 0,
        };
        (first, fold_name(&director.name))
    });
    found
}

fn year(film: &FilmDetails) -> Option<i32> {
    let date = film.released.as_deref().and_then(release_year);
    date.or_else(|| film.release_info.as_deref().and_then(release_year))
}

/// Whether two listings are one title: the same id, or the same name within a year.
fn same(a: &FilmDetails, b: &FilmDetails) -> bool {
    let shape = |kind: Kind| kind == Kind::Movie;
    shape(a.kind) == shape(b.kind)
        && (a.id == b.id
            || (fold_name(&a.name) == fold_name(&b.name)
                && year(a)
                    .zip(year(b))
                    .is_some_and(|(a, b)| (a - b).abs() <= 1)))
}

/// `films` without second listings of a title; the first wins.
fn distinct<'a>(films: impl IntoIterator<Item = &'a FilmDetails>) -> Vec<&'a FilmDetails> {
    let mut kept: Vec<&FilmDetails> = vec![];
    // By name, so telling a few thousand films apart stays quick.
    let mut named: HashMap<String, Vec<usize>> = HashMap::new();
    let mut ids = HashSet::new();
    for film in films {
        let places = named.entry(fold_name(&film.name)).or_default();
        if !ids.insert((film.kind, &film.id)) || places.iter().any(|&at| same(kept[at], film)) {
            continue;
        }
        places.push(kept.len());
        kept.push(film);
    }
    kept
}

/// Whether `film` credits `person` (already folded): as its director, or in any role.
fn credits(film: &FilmDetails, person: &str, directed: bool) -> bool {
    let is = |name: &String| fold_name(name) == person;
    film.director.iter().any(is)
        || film
            .people
            .iter()
            .any(|p| fold_name(&p.name) == person && (!directed || p.role.contains("Director")))
        || (!directed && film.cast.iter().any(is))
}

/// `name`'s films, newest first. Addons' listings come before TMDB's of the same film, since
/// their ids are the ones other addons answer to; TMDB's still fills one that has none.
pub fn films_of(
    name: &str,
    directed: bool,
    listed: &[FilmDetails],
    profile: Option<&PersonProfile>,
) -> Vec<FilmDetails> {
    let person = fold_name(name);
    let credited = profile
        .into_iter()
        .flat_map(|profile| &profile.credits)
        .filter(|credit| !directed || credit.roles.iter().any(|role| role == "Director"))
        .map(|credit| credit.card(name))
        .collect::<Vec<_>>();
    let mut films = distinct(
        listed
            .iter()
            .filter(|film| credits(film, &person, directed))
            .chain(&credited),
    )
    .into_iter()
    .cloned()
    .collect::<Vec<_>>();
    for film in films
        .iter_mut()
        .filter(|film| film.background.is_none() && film.poster.is_none())
    {
        if let Some(credit) = credited.iter().find(|credit| same(film, credit)) {
            film.background = credit.background.clone();
            film.poster = credit.poster.clone();
        }
    }
    films.sort_by_key(|film| std::cmp::Reverse(year(film)));
    films
}

/// One person's films, gathered while the view that owns this shows them.
pub struct Filmography {
    pub name: String,
    /// Only what they directed.
    directed: bool,
    state: Entity<AppState>,
    pub films: Arc<[FilmDetails]>,
    pub profile: Option<PersonProfile>,
    /// A photo an addon sent, for when TMDB has none.
    pub photo: Option<Url>,
    known: Vec<FilmDetails>,
    searched: Vec<FilmDetails>,
    /// TMDB hasn't answered yet, so a missing portrait or biography may still come.
    pub profile_pending: bool,
    finding: bool,
    searching: bool,
    asked: Option<Arc<[Descriptor]>>,
    tasks: Vec<Task<()>>,
    _state: Subscription,
}

impl Filmography {
    pub fn new(
        name: String,
        directed: bool,
        state: Entity<AppState>,
        cx: &mut Context<Self>,
    ) -> Self {
        let observer = cx.observe(&state, |this, _, cx| this.load(cx));
        let mut this = Self {
            name,
            directed,
            state,
            films: Arc::from([]),
            profile: None,
            photo: None,
            known: vec![],
            searched: vec![],
            profile_pending: true,
            finding: true,
            searching: true,
            asked: None,
            tasks: vec![],
            _state: observer,
        };
        this.load(cx);
        this
    }

    /// Whether more films may still arrive.
    pub fn loading(&self) -> bool {
        self.profile_pending || self.finding || self.searching
    }

    /// Ask everywhere, again when the installed addons change.
    fn load(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let Some(services) = state.services.clone() else {
            return;
        };
        let addons = state.account.installed.clone();
        if self
            .asked
            .as_ref()
            .is_some_and(|asked| Arc::ptr_eq(asked, &addons))
        {
            return;
        }
        self.asked = Some(addons.clone());
        // What Home has on screen counts too, saved or not.
        let home = state
            .catalog
            .page
            .as_ref()
            .map(|page| page.films.to_vec())
            .unwrap_or_default();
        (self.profile_pending, self.finding, self.searching) = (true, true, true);
        let mut known = services.known_films(addons.clone());
        let mut person = services.person(Priority::Visible, self.name.clone());
        let (search, mut results) = services.search(addons, self.name.clone());
        self.tasks = vec![
            cx.spawn(async move |this, cx| {
                let mut found = (&mut known.0).await.unwrap_or_default();
                let _ = this.update(cx, |this, cx| {
                    found.extend(home);
                    let person = fold_name(&this.name);
                    found.retain(|film| credits(film, &person, this.directed));
                    this.known = found;
                    this.finding = false;
                    this.gather(cx);
                });
            }),
            cx.spawn(async move |this, cx| {
                let found = (&mut person.0).await.ok().flatten().flatten();
                let _ = this.update(cx, |this, cx| {
                    this.profile = found.or(this.profile.take());
                    this.profile_pending = false;
                    this.gather(cx);
                });
            }),
            cx.spawn(async move |this, cx| {
                let _search = search;
                while let Some(event) = results.next().await {
                    let (ResourceEvent::CacheHit(films) | ResourceEvent::Fresh(films)) = event
                    else {
                        continue;
                    };
                    let updated = this.update(cx, |this, cx| {
                        this.searched = films;
                        this.gather(cx);
                    });
                    if updated.is_err() {
                        return;
                    }
                }
                let _ = this.update(cx, |this, cx| {
                    this.searching = false;
                    cx.notify();
                });
            }),
        ];
    }

    fn gather(&mut self, cx: &mut Context<Self>) {
        let listed = [self.known.as_slice(), self.searched.as_slice()].concat();
        let films = films_of(&self.name, self.directed, &listed, self.profile.as_ref());
        let person = fold_name(&self.name);
        self.photo = listed
            .iter()
            .flat_map(|film| &film.people)
            .find(|p| p.photo.is_some() && fold_name(&p.name) == person)
            .and_then(|p| p.photo.clone());
        if *films != *self.films {
            self.films = films.into();
        }
        cx.notify();
    }

    /// The TMDB id of a card that came from TMDB's credits, which addons may not know.
    fn borrowed(&self, film: &FilmDetails) -> Option<u64> {
        let id = film.id.strip_prefix("tmdb:")?.parse().ok()?;
        self.profile
            .as_ref()?
            .credits
            .iter()
            .any(|credit| credit.tmdb_id == id && credit.kind == film.kind)
            .then_some(id)
    }
}

type Ids = HashMap<(Kind, u64), Option<String>>;
/// IMDb ids found for TMDB's titles this session.
static IDS: LazyLock<Mutex<Ids>> = LazyLock::new(Mutex::default);

fn ids() -> std::sync::MutexGuard<'static, Ids> {
    IDS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The pointer rests on a TMDB card: find its IMDb id now, so opening it needn't wait.
pub fn warm(of: &Entity<Filmography>, index: usize, cx: &mut gpui::App) {
    let (Some((kind, id)), Some(services)) = ({
        let this = of.read(cx);
        (
            this.films
                .get(index)
                .and_then(|film| Some((film.kind, this.borrowed(film)?))),
            this.state.read(cx).services.clone(),
        )
    }) else {
        return;
    };
    if ids().contains_key(&(kind, id)) {
        return;
    }
    cx.spawn(async move |_| {
        let mut job = services.imdb_id(kind, id);
        if let Ok(found) = (&mut job.0).await {
            ids().insert((kind, id), found);
        }
    })
    .detach();
}

/// Runs `then` with `film` under the id addons know it by: at once for an addon's own listing,
/// or once TMDB has said for one of its credits. Keep the task; dropping it cancels.
pub fn with_addon_id<V: 'static>(
    host: &mut V,
    of: &Entity<Filmography>,
    mut film: FilmDetails,
    window: &mut Window,
    cx: &mut Context<V>,
    then: impl FnOnce(&mut V, FilmDetails, &mut Window, &mut Context<V>) + 'static,
) -> Option<Task<()>> {
    let borrowed = of.read(cx).borrowed(&film);
    let services = of.read(cx).state.read(cx).services.clone();
    let known = borrowed.and_then(|id| ids().get(&(film.kind, id)).cloned());
    let (Some(id), Some(services), None) = (borrowed, services, known.as_ref()) else {
        if let Some(Some(id)) = known {
            film.id = id;
        }
        then(host, film, window, cx);
        return None;
    };
    Some(cx.spawn_in(window, async move |this, cx| {
        let mut job = services.imdb_id(film.kind, id);
        if let Ok(found) = (&mut job.0).await {
            ids().insert((film.kind, id), found.clone());
            if let Some(found) = found {
                film.id = found;
            }
        }
        let _ = this.update_in(cx, |this, window, cx| then(this, film, window, cx));
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use panorama_core::tmdb::PersonCredit;

    fn film(id: &str, name: &str, year: &str, director: &[&str]) -> FilmDetails {
        FilmDetails {
            id: id.into(),
            name: name.into(),
            release_info: Some(year.into()),
            released: None,
            director: director.iter().map(|name| (*name).into()).collect(),
            background: None,
            ..crate::fixtures::films().remove(0)
        }
    }

    #[test]
    fn directors_are_counted_once_a_film_and_sorted() {
        let films = [
            film("tt1", "Paris, Texas", "1984", &["Wim Wenders"]),
            film("kitsu:9", "Paris Texas", "1984", &["Wim Wenders"]),
            film("tt2", "Perfect Days", "2023", &["Wim Wenders"]),
            film("tt3", "Vagabond", "1985", &["Agnès Varda"]),
            film("tt4", "Faces Places", "2017", &["Agnes Varda", "JR", " "]),
            film("tt5", "Aftersun", "2022", &["Charlotte Wells"]),
        ];
        let listed = |sort| {
            directors(&films, sort)
                .into_iter()
                .map(|director| (director.name, director.titles))
                .collect::<Vec<_>>()
        };
        let named = |name: &str, titles| (name.to_owned(), titles);
        assert_eq!(
            listed(DirectorSort::Titles),
            [
                named("Agnès Varda", 2),
                named("Wim Wenders", 2),
                named("Charlotte Wells", 1),
                named("JR", 1)
            ]
        );
        assert_eq!(
            listed(DirectorSort::Name)
                .into_iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>(),
            ["Agnès Varda", "Charlotte Wells", "JR", "Wim Wenders"]
        );
    }

    #[test]
    fn addon_listings_win_over_tmdbs_and_namesakes_stay_out() {
        let credit = |id, title: &str, released: &str, role: &str| PersonCredit {
            tmdb_id: id,
            kind: Kind::Movie,
            title: title.into(),
            released: released.into(),
            overview: None,
            backdrop: Some("https://image.tmdb.org/t/p/original/a.jpg".parse().unwrap()),
            poster: None,
            roles: vec![role.into()],
        };
        let profile = PersonProfile {
            name: "Wim Wenders".into(),
            credits: vec![
                credit(1, "Paris, Texas", "1984-08-22", "Director"),
                credit(2, "Pina", "2011-02-13", "Director"),
                credit(3, "A Role", "1999-01-01", "Actor"),
            ],
            ..Default::default()
        };
        let listed = [
            film("tt1", "Paris, Texas", "1984", &["Wim Wenders"]),
            film("tt9", "Wim Wenders, Desperado", "2020", &["Eric Friedler"]),
        ];
        let shown = |directed, profile| {
            films_of("wim wenders", directed, &listed, profile)
                .into_iter()
                .map(|film| film.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(true, None), ["tt1"]);
        assert_eq!(shown(true, Some(&profile)), ["tmdb:2", "tt1"]);
        assert_eq!(shown(false, Some(&profile)), ["tmdb:2", "tmdb:3", "tt1"]);
        let films = films_of("Wim Wenders", true, &listed, Some(&profile));
        assert!(
            films[1].background.is_some(),
            "TMDB's still fills a bare listing"
        );
    }
}
