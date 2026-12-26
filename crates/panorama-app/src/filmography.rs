//! Someone's films, for Explore's directors and a person's page: the ones already on this
//! computer, what the addons find under their name, and TMDB's credits.
use crate::{
    app_state::AppState, film_grid::sections::Section, grid_page::Grouped,
    routes::festival::release_year,
};
use futures::StreamExt;
use gpui::{Context, Entity, Subscription, Task, Window};
use panorama_core::{
    addons::{FailureKind, FilmDetails, Kind, ResourceEvent, merge_credits},
    credits::fold_name,
    net::Priority,
    stremio::Descriptor,
    tmdb::{PersonProfile, TmdbError},
};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use url::Url;

/// The films show together once most of them are known, or after this long with those there are.
const PATIENCE: Duration = Duration::from_millis(2500);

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
        let mut counted = HashSet::new();
        for name in &film.director {
            let key = fold_name(name);
            if key.is_empty() || !counted.insert(key.clone()) {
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

/// `shown` with what is now known about each, then everyone else in `found`.
pub fn join(shown: &[Director], found: Vec<Director>) -> Vec<Director> {
    let places = shown
        .iter()
        .enumerate()
        .map(|(at, director)| (fold_name(&director.name), at))
        .collect::<HashMap<_, _>>();
    let mut joined = shown.to_vec();
    for director in found {
        match places.get(&fold_name(&director.name)) {
            Some(&at) => joined[at] = director,
            None => joined.push(director),
        }
    }
    joined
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

/// `films` without second listings of a title; the first wins, with any credits only a later
/// one has.
fn distinct<'a>(films: impl IntoIterator<Item = &'a FilmDetails>) -> Vec<Cow<'a, FilmDetails>> {
    let mut kept: Vec<Cow<FilmDetails>> = vec![];
    // By name, so telling a few thousand films apart stays quick.
    let mut named: HashMap<String, Vec<usize>> = HashMap::new();
    let mut ids = HashMap::new();
    for film in films {
        let places = named.entry(fold_name(&film.name)).or_default();
        let had = ids
            .get(&(film.kind, &film.id))
            .copied()
            .or_else(|| places.iter().copied().find(|&at| same(&kept[at], film)));
        let at = had.unwrap_or(kept.len());
        ids.insert((film.kind, &film.id), at);
        match had {
            Some(at) => merge_credits(&mut kept[at], film),
            None => {
                places.push(at);
                kept.push(Cow::Borrowed(film));
            }
        }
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
    .map(Cow::into_owned)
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

/// `films` in place of `shown`: each keeps its card's place and picture, and those not shown yet
/// come last, so no card moves while it is looked at. Returns the ids that changed, as when an addon's listing takes over from TMDB's: kind, before and after.
fn keep_shown(shown: &[FilmDetails], films: &mut [FilmDetails]) -> Vec<(Kind, String, String)> {
    films.sort_by_cached_key(|film| {
        let place = shown.iter().position(|had| same(had, film));
        place.unwrap_or(shown.len())
    });
    let mut renamed = vec![];
    for film in films {
        let Some(had) = shown.iter().find(|had| same(had, film)) else {
            continue;
        };
        if had.background.is_some() || had.poster.is_some() {
            film.background = had.background.clone();
            film.poster = had.poster.clone();
        }
        if had.id != film.id && had.kind == film.kind {
            renamed.push((film.kind, had.id.clone(), film.id.clone()));
        }
    }
    renamed
}

/// A role as TMDB's credits would name it; addons word some their own way.
pub fn role_name(role: &str) -> &str {
    match role {
        "Cast" => "Actor",
        "Screenplay" | "Writer" => "Screenwriter",
        role => role,
    }
}

/// What `name` did on each of `films`: as TMDB credits them, or else as the listing does.
fn roles_on(
    name: &str,
    films: &[FilmDetails],
    profile: Option<&PersonProfile>,
) -> Vec<Vec<String>> {
    let person = fold_name(name);
    let is = |other: &String| fold_name(other) == person;
    let mut credited: HashMap<String, Vec<(FilmDetails, &[String])>> = HashMap::new();
    for credit in profile.into_iter().flat_map(|profile| &profile.credits) {
        let title = credited.entry(fold_name(&credit.title)).or_default();
        title.push((credit.card(name), &credit.roles));
    }
    films
        .iter()
        .map(|film| {
            let known = credited.get(&fold_name(&film.name));
            let known = known.and_then(|cards| cards.iter().find(|(card, _)| same(film, card)));
            if let Some((_, roles)) = known {
                return roles.to_vec();
            }
            let listed = film.people.iter().filter(|p| is(&p.name));
            let listed = listed.flat_map(|p| p.role.split(", ")).map(role_name);
            let mut roles: Vec<String> = vec![];
            for role in (film
                .director
                .iter()
                .any(is)
                .then_some("Director")
                .into_iter())
            .chain(film.cast.iter().any(is).then_some("Actor"))
            .chain(listed)
            {
                if !role.is_empty() && !roles.iter().any(|had| had == role) {
                    roles.push(role.into());
                }
            }
            roles
        })
        .collect()
}

/// `films` under a heading for each role in `did`, in `order` first. One with several roles is
/// under each of them; any without one come last.
pub fn by_role(films: &[FilmDetails], did: &[Vec<String>], order: &[String]) -> Grouped {
    let mut titles: Vec<&str> = order.iter().map(String::as_str).collect();
    for role in did.iter().flatten() {
        if !titles.contains(&role.as_str()) {
            titles.push(role);
        }
    }
    let mut cards = vec![];
    let mut sections = vec![];
    let mut group = |title: &str, belongs: &dyn Fn(&[String]) -> bool| {
        let start = cards.len();
        let under = films.iter().enumerate();
        cards.extend(
            under
                .filter(|(at, _)| belongs(did.get(*at).map_or(&[], Vec::as_slice)))
                .map(|(_, film)| film.clone()),
        );
        if cards.len() > start {
            sections.push(Section {
                title: title.into(),
                films: cards.len() - start,
            });
        }
    };
    for title in titles {
        group(title, &|roles| roles.iter().any(|role| role == title));
    }
    group("Films & Series", &|roles| roles.is_empty());
    (cards.into(), sections.into())
}

/// What the films were last asked for: the installed addons, and which TMDB key.
type Asked = (Arc<[Descriptor]>, u64);

/// Whether what was asked then still stands for `addons` and the TMDB key in force now.
fn current(asked: Option<&Asked>, addons: &Arc<[Descriptor]>, tmdb_revision: u64) -> bool {
    asked.is_some_and(|(asked, revision)| Arc::ptr_eq(asked, addons) && *revision == tmdb_revision)
}

/// Which sources have answered.
#[derive(Clone, Copy, Debug, Default)]
struct Heard {
    /// Films saved on this computer.
    known: bool,
    /// Whether TMDB answered, and if so whether it knows the person.
    profile: Option<bool>,
    search: bool,
    /// [`PATIENCE`] ran out.
    late: bool,
}

impl Heard {
    fn everyone(self) -> bool {
        self.known && self.profile.is_some() && self.search
    }

    /// Whether the films can show: TMDB's credits are nearly all of them, and without those the
    /// addons' search is. What arrives after that waits for the last source, so the list changes
    /// once at most.
    fn enough(self) -> bool {
        self.late || self.everyone() || (self.known && self.profile == Some(true))
    }
}

/// One person's films, gathered while the view that owns this shows them.
pub struct Filmography {
    pub name: String,
    /// Only what they directed.
    directed: bool,
    state: Entity<AppState>,
    pub films: Arc<[FilmDetails]>,
    /// What they did on each of `films`; empty when only what they directed is listed.
    pub did: Vec<Vec<String>>,
    pub profile: Option<PersonProfile>,
    /// A photo an addon sent, for when TMDB has none.
    pub photo: Option<Url>,
    known: Vec<FilmDetails>,
    searched: Vec<FilmDetails>,
    heard: Heard,
    /// Why the addons could not be searched; an empty list then says nothing about them.
    pub failure: Option<FailureKind>,
    asked: Option<Asked>,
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
            did: vec![],
            profile: None,
            photo: None,
            known: vec![],
            searched: vec![],
            heard: Heard::default(),
            failure: None,
            asked: None,
            tasks: vec![],
            _state: observer,
        };
        this.load(cx);
        this
    }

    /// Whether more films may still arrive.
    pub fn loading(&self) -> bool {
        !self.heard.everyone()
    }

    /// TMDB hasn't answered yet, so a missing portrait or biography may still come.
    pub fn profile_pending(&self) -> bool {
        self.heard.profile.is_none()
    }

    /// Ask everywhere once more, after a search that failed.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        self.asked = None;
        self.load(cx);
        cx.notify();
    }

    /// Ask everywhere, again when the installed addons or the TMDB key change.
    fn load(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let Some(services) = state.services.clone() else {
            return;
        };
        let addons = state.account.installed.clone();
        let revision = state.tmdb_revision;
        if current(self.asked.as_ref(), &addons, revision) {
            return;
        }
        self.asked = Some((addons.clone(), revision));
        self.failure = None;
        // What Home has on screen counts too, saved or not.
        let home = state
            .catalog
            .page
            .as_ref()
            .map(|page| page.films.to_vec())
            .unwrap_or_default();
        self.heard = Heard::default();
        let mut known = services.known_films(addons.clone());
        let mut person = services.person(Priority::Visible, self.name.clone());
        let (search, mut results) = services.search_person(addons, self.name.clone());
        self.tasks = vec![
            cx.spawn(async move |this, cx| {
                let mut found = (&mut known.0).await.unwrap_or_default();
                let _ = this.update(cx, |this, cx| {
                    found.extend(home);
                    let person = fold_name(&this.name);
                    found.retain(|film| credits(film, &person, this.directed));
                    this.known = found;
                    this.heard.known = true;
                    this.gather(cx);
                });
            }),
            cx.spawn(async move |this, cx| {
                let found = (&mut person.0).await.ok().flatten().flatten();
                let _ = this.update(cx, |this, cx| {
                    this.profile = found.or(this.profile.take());
                    this.heard.profile = Some(this.profile.is_some());
                    this.gather(cx);
                });
            }),
            cx.spawn(async move |this, cx| {
                let _search = search;
                while let Some(event) = results.next().await {
                    let updated = this.update(cx, |this, cx| match event {
                        ResourceEvent::CacheHit(films) | ResourceEvent::Fresh(films) => {
                            this.searched = films;
                            this.gather(cx);
                        }
                        ResourceEvent::Failed(kind) => this.failure = Some(kind),
                    });
                    if updated.is_err() {
                        return;
                    }
                }
                let _ = this.update(cx, |this, cx| {
                    this.heard.search = true;
                    this.gather(cx);
                });
            }),
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PATIENCE).await;
                let _ = this.update(cx, |this, cx| {
                    this.heard.late = true;
                    this.gather(cx);
                });
            }),
        ];
    }

    fn gather(&mut self, cx: &mut Context<Self>) {
        let listed = [self.known.as_slice(), self.searched.as_slice()].concat();
        let mut films = films_of(&self.name, self.directed, &listed, self.profile.as_ref());
        let person = fold_name(&self.name);
        self.photo = listed
            .iter()
            .flat_map(|film| &film.people)
            .find(|p| p.photo.is_some() && fold_name(&p.name) == person)
            .and_then(|p| p.photo.clone());
        let settled = self.films.is_empty() || self.heard.everyone();
        if self.heard.enough() && settled {
            for (kind, from, to) in keep_shown(&self.films, &mut films) {
                crate::artwork::rename(kind, &from, &to);
                crate::missing_credits::rename(kind, &from, &to);
            }
            if !self.directed {
                self.did = roles_on(&self.name, &films, self.profile.as_ref());
            }
            if *films != *self.films {
                self.films = films.into();
            }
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

/// Keeps what TMDB said, that a title has no id included. A lookup that failed is asked again.
fn remember(ids: &mut Ids, title: (Kind, u64), answer: &Result<Option<String>, TmdbError>) {
    if let Ok(found) = answer {
        ids.insert(title, found.clone());
    }
}
/// IMDb ids found for TMDB's titles this session.
static IDS: LazyLock<Mutex<Ids>> = LazyLock::new(Mutex::default);

fn ids() -> std::sync::MutexGuard<'static, Ids> {
    IDS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// TMDB named a title's IMDb id along with its artwork, so it needn't be asked for.
pub fn learn(kind: Kind, id: &str, imdb: &str) {
    if let Some(tmdb) = id.strip_prefix("tmdb:").and_then(|id| id.parse().ok()) {
        ids().insert((kind, tmdb), Some(imdb.to_owned()));
    }
}

/// The pointer rests on a TMDB card: find its IMDb id now, so opening it needn't wait.
pub fn warm(of: &Entity<Filmography>, film: &FilmDetails, cx: &mut gpui::App) {
    let (Some((kind, id)), Some(services)) = ({
        let this = of.read(cx);
        (
            this.borrowed(film).map(|id| (film.kind, id)),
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
        if let Ok(answer) = (&mut job.0).await {
            remember(&mut ids(), (kind, id), &answer);
        }
    })
    .detach();
}

/// The id addons know a title by: `id` itself, unless it is TMDB's and TMDB says which IMDb one
/// it is.
pub async fn addon_id(services: &Arc<crate::services::Services>, kind: Kind, id: String) -> String {
    let Some(tmdb) = id.strip_prefix("tmdb:").and_then(|id| id.parse().ok()) else {
        return id;
    };
    let known = ids().get(&(kind, tmdb)).cloned();
    let found = match known {
        Some(known) => known,
        None => {
            let mut job = services.imdb_id(kind, tmdb);
            let Ok(answer) = (&mut job.0).await else {
                return id;
            };
            remember(&mut ids(), (kind, tmdb), &answer);
            answer.ok().flatten()
        }
    };
    found.unwrap_or(id)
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
        if let Ok(answer) = (&mut job.0).await {
            remember(&mut ids(), (film.kind, id), &answer);
            if let Ok(Some(found)) = answer {
                film.id = found;
            }
        }
        let _ = this.update_in(cx, |this, window, cx| then(this, film, window, cx));
    }))
}

/// A film's lookup is over, so nothing is pending; whether its page is still there to open it.
pub fn resolved<T>(opening: &mut Option<T>, current: bool) -> bool {
    *opening = None;
    current
}

/// Leaving the page drops its pending lookup, so coming back can't set off a stale open.
pub fn cancel_if_left<T>(opening: &mut Option<T>, current: bool) {
    if !current {
        *opening = None;
    }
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
    fn films_wait_for_tmdb_or_every_addon_but_not_for_ever() {
        let heard = |known, profile, search, late| Heard {
            known,
            profile,
            search,
            late,
        };
        assert!(
            !heard(true, None, true, false).enough(),
            "TMDB is on its way"
        );
        assert!(heard(true, Some(true), false, false).enough());
        assert!(
            !heard(true, Some(false), false, false).enough(),
            "only the addons are left to ask"
        );
        assert!(heard(true, Some(false), true, false).enough());
        assert!(heard(false, None, false, true).enough());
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
    fn directors_found_later_go_after_the_ones_shown() {
        let one = film("tt1", "Paris, Texas", "1984", &["Wim Wenders"]);
        let more = [
            film("tt3", "Vagabond", "1985", &["Agnès Varda"]),
            film("tt4", "Cléo from 5 to 7", "1962", &["Agnès Varda"]),
            one.clone(),
        ];
        let shown = directors(&[one], DirectorSort::Titles);
        let joined = join(&shown, directors(&more, DirectorSort::Titles));
        let names = joined.iter().map(|d| d.name.as_str()).collect::<Vec<_>>();
        assert_eq!(names, ["Wim Wenders", "Agnès Varda"]);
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

    #[test]
    fn a_shown_film_keeps_its_place_and_picture_and_late_ones_come_last() {
        let picture = |name: &str| Some(format!("https://a.test/{name}.jpg").parse().unwrap());
        let mut paris = film("tmdb:1", "Paris, Texas", "1984", &[]);
        paris.background = picture("shown");
        let shown = [film("tt2", "Pina", "2011", &[]), paris];
        let mut films = [
            film("tt9", "Perfect Days", "2023", &[]),
            film("tt8", "Submergence", "2017", &[]),
            film("tt2", "Pina", "2011", &[]),
            film("tt1", "Paris, Texas", "1984", &[]),
        ];
        films[0].background = picture("new");
        films[3].background = picture("other");
        let renamed = keep_shown(&shown, &mut films);
        let ids: Vec<_> = films.iter().map(|film| film.id.as_str()).collect();
        assert_eq!(ids, ["tt2", "tt1", "tt9", "tt8"]);
        assert_eq!(films[1].background, picture("shown"));
        assert_eq!(films[2].background, picture("new"));
        assert_eq!(renamed, [(Kind::Movie, "tmdb:1".into(), "tt1".into())]);
    }

    #[test]
    fn films_go_under_each_role_known_for_first() {
        let credit = |id, title: &str, roles: &[&str]| PersonCredit {
            tmdb_id: id,
            kind: Kind::Movie,
            title: title.into(),
            released: "2000-01-01".into(),
            overview: None,
            backdrop: None,
            poster: None,
            roles: roles.iter().map(|role| (*role).into()).collect(),
        };
        let profile = PersonProfile {
            name: "Agnès Varda".into(),
            credits: vec![
                credit(1, "Both", &["Director", "Screenwriter"]),
                credit(2, "Acted", &["Actor"]),
            ],
            ..Default::default()
        };
        let films = [
            film("tt1", "Both", "2000", &["Agnès Varda"]),
            film("tmdb:2", "Acted", "2000", &[]),
            film("tt3", "Unknown to TMDB", "1999", &["Agnes Varda"]),
            film("tt4", "No role", "1998", &[]),
        ];
        let did = roles_on("Agnès Varda", &films, Some(&profile));
        let order = ["Director", "Producer", "Actor"].map(String::from);
        let (cards, sections) = by_role(&films, &did, &order);
        let heads: Vec<_> = sections
            .iter()
            .map(|s| (s.title.as_str(), s.films))
            .collect();
        assert_eq!(
            heads,
            [
                ("Director", 2),
                ("Actor", 1),
                ("Screenwriter", 1),
                ("Films & Series", 1)
            ]
        );
        let ids: Vec<_> = cards.iter().map(|film| film.id.as_str()).collect();
        assert_eq!(ids, ["tt1", "tt3", "tmdb:2", "tt1", "tt4"]);
    }

    #[test]
    fn a_later_listing_supplies_the_director_the_first_lacks() {
        let films = [
            film("tt3", "Vagabond", "1985", &[]),
            film("tt3", "Vagabond", "1985", &["Agnès Varda"]),
            film("kitsu:1", "Vagabond", "1985", &["Agnes Varda"]),
        ];
        let found = directors(&films, DirectorSort::Titles);
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].name.as_str(), found[0].titles),
            ("Agnès Varda", 1)
        );
    }

    #[test]
    fn two_spellings_on_one_film_count_once() {
        let films = [film(
            "tt3",
            "Vagabond",
            "1985",
            &["Agnès Varda", "Agnes Varda"],
        )];
        assert_eq!(directors(&films, DirectorSort::Titles)[0].titles, 1);
    }

    #[test]
    fn a_failed_id_lookup_is_asked_again() {
        let (mut ids, title) = (Ids::new(), (Kind::Movie, 1));
        remember(&mut ids, title, &Err(TmdbError::Network));
        assert!(!ids.contains_key(&title));
        remember(&mut ids, title, &Ok(Some("tt1".into())));
        assert_eq!(ids[&title].as_deref(), Some("tt1"));
        remember(&mut ids, (Kind::Series, 2), &Ok(None));
        assert_eq!(ids.get(&(Kind::Series, 2)), Some(&None), "it has none");
    }

    #[test]
    fn a_new_tmdb_key_or_addon_set_asks_again() {
        let addons: Arc<[Descriptor]> = Arc::from([]);
        let asked = (addons.clone(), 0);
        assert!(current(Some(&asked), &addons, 0));
        assert!(!current(Some(&asked), &addons, 1));
        assert!(!current(Some(&asked), &Arc::from(vec![]), 0));
        assert!(!current(None, &addons, 0));
    }

    #[test]
    fn a_pending_open_ends_when_resolved_or_left() {
        let mut opening = Some(());
        cancel_if_left(&mut opening, true);
        assert!(opening.is_some());
        cancel_if_left(&mut opening, false);
        assert!(opening.is_none(), "back again, nothing is left to fire");
        for current in [true, false] {
            let mut opening = Some(());
            assert_eq!(resolved(&mut opening, current), current);
            assert!(opening.is_none());
        }
    }
}
