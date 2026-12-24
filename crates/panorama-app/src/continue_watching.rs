use crate::services::Services;
use futures::StreamExt;
use gpui::{Context, Task};
use panorama_core::{
    addons::{Airing, FilmDetails, Kind, ResourceEvent, next_after, today},
    stremio::{ContinueItem, FilmMeta, ResumePoint, Standing},
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

/// How long after a failed details lookup it is tried again. A show's next episode only shows
/// once its details are in, and a connection that was down at startup is often back in seconds.
const RETRY_AFTER: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(180),
];

/// The most cards the row shows, counted after dropping the shows with nothing to go on with.
const CARDS: usize = 20;

/// What the Continue row and the hero render. `film` starts as a stub built from the library item
/// (name, poster) and is replaced by addon details as they arrive.
#[derive(Clone, Debug)]
pub struct ContinueCard {
    /// Shared, since a show's holds every episode and the row draws it each frame.
    pub film: Arc<FilmDetails>,
    pub resume: ResumePoint,
    pub progress: f32,
    /// The show is between episodes and `resume` names the next one, at its start.
    pub up_next: bool,
}

impl ContinueCard {
    /// The episode in progress, once the show's details have arrived.
    pub fn episode(&self) -> Option<&panorama_core::addons::Episode> {
        let id = self.resume.video_id.as_ref()?;
        self.film.episodes.iter().find(|episode| episode.id == *id)
    }

    /// What the card says over its title: the episode in progress, or the one up next.
    pub fn note(&self) -> Option<String> {
        let episode = self.episode()?;
        Some(if self.up_next {
            format!("Up next: S{} E{}", episode.season, episode.number)
        } else {
            crate::routes::player::up_next::episode_line(episode)
        })
    }
}

/// Owned by AppState and shared by every Home history entry. The single writer of continue state.
pub struct ContinueWatching {
    items: Arc<[ContinueItem]>,
    details: HashMap<String, Arc<FilmDetails>>,
    /// One details request per id, in flight, waiting to retry or done; dropping a task aborts
    /// its job.
    requested: HashMap<String, Task<()>>,
    /// Derived from `items` and `details` by `rebuild`, never written elsewhere.
    cards: Arc<[ContinueCard]>,
    library: Option<Task<()>>,
    services: Option<Arc<Services>>,
}

impl ContinueWatching {
    /// Fixtures (no session) show `fixtures::continue_items`; without services the row stays empty.
    pub fn new(services: Option<Arc<Services>>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            items: Arc::new([]),
            details: HashMap::new(),
            requested: HashMap::new(),
            cards: Arc::new([]),
            library: None,
            services: None,
        };
        this.restart(services, cx);
        this
    }

    pub fn restart(&mut self, services: Option<Arc<Services>>, cx: &mut Context<Self>) {
        self.library = None;
        self.services = None;
        self.requested.clear();
        self.set_items(vec![], cx);
        let Some(services) = services else {
            return;
        };
        let (job, mut receiver) = services.continue_watching();
        self.library = Some(cx.spawn(async move |entity, cx| {
            let _job = job;
            while let Some(items) = receiver.next().await {
                if entity
                    .update(cx, |this, cx| this.set_items(items, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
        self.services = Some(services);
    }

    pub fn cards(&self) -> Arc<[ContinueCard]> {
        self.cards.clone()
    }

    fn set_items(&mut self, items: Vec<ContinueItem>, cx: &mut Context<Self>) {
        let Some(wanted) = reconcile(&self.items, &items, &self.details, &self.requested) else {
            return;
        };
        let keep: HashSet<&str> = items.iter().map(|item| item.film.id.as_str()).collect();
        self.requested.retain(|id, _| keep.contains(id.as_str()));
        self.details.retain(|id, _| keep.contains(id.as_str()));
        self.items = items.into();
        for id in wanted {
            let kind = self
                .items
                .iter()
                .find(|item| item.film.id == id)
                .map_or(Kind::Movie, |item| item.film.kind);
            self.request(kind, id, cx);
        }
        self.rebuild();
        cx.notify();
    }

    fn request(&mut self, kind: Kind, id: String, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let key = id.clone();
        let task = cx.spawn(async move |entity, cx| {
            for wait in std::iter::once(None).chain(RETRY_AFTER.map(Some)) {
                if let Some(wait) = wait {
                    cx.background_executor().timer(wait).await;
                }
                let (job, mut receiver) = services.details(kind, id.clone());
                let _job = job;
                let mut found = false;
                while let Some(event) = receiver.next().await {
                    let (ResourceEvent::CacheHit(details) | ResourceEvent::Fresh(details)) = event
                    else {
                        continue;
                    };
                    found = true;
                    let id = id.clone();
                    if entity
                        .update(cx, |this, cx| {
                            this.details.insert(id, Arc::new(details));
                            this.rebuild();
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                if found {
                    return;
                }
            }
            // The stub stays until the list next changes, which asks again.
            let _ = entity.update(cx, |this, _| this.requested.remove(&id));
        });
        self.requested.insert(key, task);
    }

    fn rebuild(&mut self) {
        self.cards = build_cards(&self.items, &self.details, &today());
    }
}

/// Ids that need a details request, or `None` when `next` changes nothing.
fn reconcile<T>(
    current: &[ContinueItem],
    next: &[ContinueItem],
    details: &HashMap<String, Arc<FilmDetails>>,
    requested: &HashMap<String, T>,
) -> Option<Vec<String>> {
    if current == next {
        return None;
    }
    Some(
        next.iter()
            .map(|item| &item.film.id)
            .filter(|id| !details.contains_key(*id) && !requested.contains_key(*id))
            .cloned()
            .collect(),
    )
}

fn build_cards(
    items: &[ContinueItem],
    details: &HashMap<String, Arc<FilmDetails>>,
    today: &str,
) -> Arc<[ContinueCard]> {
    items
        .iter()
        .filter_map(|item| {
            let film = details
                .get(&item.film.id)
                .cloned()
                .unwrap_or_else(|| Arc::new(stub(&item.film)));
            Some(ContinueCard {
                resume: continues_at(item, &film, today)?,
                progress: item.progress(),
                up_next: item.standing != Standing::InProgress,
                film,
            })
        })
        .take(CARDS)
        .collect()
}

/// Where `item` goes on. The account names the episode after a finished one without looking at
/// its air date, so a show between episodes has no card until its details say the next one is
/// out: not while they load, and not while the viewer is caught up.
fn continues_at(item: &ContinueItem, film: &FilmDetails, today: &str) -> Option<ResumePoint> {
    let at = item.resume.video_id.as_deref();
    let next = match item.standing {
        Standing::InProgress => return Some(item.resume.clone()),
        Standing::Ended => next_after(&film.episodes, at?, today),
        Standing::Next | Standing::Cleared => {
            let airing = Airing::on(&film.episodes, today);
            let named = film.episodes.iter().find(|ep| Some(ep.id.as_str()) == at);
            named.filter(|episode| airing.aired(episode))
        }
    }?;
    Some(ResumePoint {
        video_id: Some(next.id.clone()),
        ..item.resume.clone()
    })
}

fn stub(meta: &FilmMeta) -> FilmDetails {
    FilmDetails {
        id: meta.id.clone(),
        kind: meta.kind,
        name: meta.name.clone(),
        release_info: None,
        released: None,
        runtime: None,
        genres: vec![],
        description: None,
        director: vec![],
        origin_country: None,
        original_name: None,
        cast: vec![],
        people: vec![],
        poster: meta.poster.clone(),
        background: None,
        logo: None,
        imdb_rating: None,
        links: vec![],
        episodes: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, offset_secs: f64) -> ContinueItem {
        ContinueItem {
            film: FilmMeta {
                id: id.into(),
                kind: Kind::Movie,
                name: id.to_uppercase(),
                poster: None,
            },
            resume: ResumePoint {
                offset_secs,
                duration_secs: 100.0,
                video_id: None,
            },
            standing: Standing::InProgress,
        }
    }

    #[test]
    fn a_show_between_episodes_has_a_card_only_once_the_next_one_is_out() {
        let show = crate::fixtures::details("tmdb:200").unwrap();
        let ids: Vec<String> = show.episodes.iter().map(|ep| ep.id.clone()).collect();
        let details = HashMap::from([(show.id.clone(), Arc::new(show.clone()))]);
        let card = |standing, video_id: &str, details: &HashMap<_, _>| {
            let item = ContinueItem {
                film: FilmMeta {
                    id: show.id.clone(),
                    kind: Kind::Series,
                    name: show.name.clone(),
                    poster: None,
                },
                resume: ResumePoint {
                    offset_secs: 0.0,
                    duration_secs: 0.0,
                    video_id: Some(video_id.into()),
                },
                standing,
            };
            let cards = build_cards(&[item], details, "2026-01-01");
            cards.first().map(|card| {
                assert!(card.up_next);
                assert_eq!(card.progress, 0.0);
                card.note().unwrap()
            })
        };
        // Season one has six episodes; the sixth of season two airs in 2099.
        let next = Some("Up next: S2 E1".to_owned());
        assert_eq!(card(Standing::Next, &ids[6], &details), next);
        assert_eq!(card(Standing::Ended, &ids[5], &details), next);
        assert_eq!(card(Standing::Next, &ids[11], &details), None, "unaired");
        assert_eq!(card(Standing::Ended, &ids[10], &details), None, "caught up");
        assert_eq!(card(Standing::Next, "gone", &details), None);
        assert_eq!(card(Standing::Next, &ids[6], &HashMap::new()), None);
    }

    #[test]
    fn caught_up_shows_take_no_place_in_the_row() {
        let show = crate::fixtures::details("tmdb:200").unwrap();
        let caught_up = |index: usize| {
            let id = format!("show{index}");
            let mut film = show.clone();
            film.id.clone_from(&id);
            let mut waiting = item(&id, 0.0);
            waiting.film.kind = Kind::Series;
            waiting.resume.video_id = Some(show.episodes[10].id.clone());
            waiting.standing = Standing::Ended;
            (waiting, (id, Arc::new(film)))
        };
        let (mut items, details): (Vec<_>, HashMap<_, _>) = (0..CARDS).map(caught_up).unzip();
        items.push(item("film", 25.0));
        let cards = build_cards(&items, &details, "2026-01-01");
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].film.id, "film");
        let many: Vec<_> = (0..CARDS + 5).map(|n| item(&n.to_string(), 25.0)).collect();
        assert_eq!(build_cards(&many, &details, "2026-01-01").len(), CARDS);
    }

    #[test]
    fn identical_items_change_nothing() {
        let items = vec![item("a", 10.0), item("b", 20.0)];
        let none = HashMap::<String, ()>::new();
        assert_eq!(reconcile(&items, &items, &HashMap::new(), &none), None);
    }

    #[test]
    fn requests_only_ids_without_details_or_a_job() {
        let current = vec![item("a", 10.0)];
        let next = vec![
            item("a", 10.0),
            item("b", 20.0),
            item("c", 30.0),
            item("d", 40.0),
        ];
        let details = HashMap::from([("b".to_string(), Arc::new(stub(&next[1].film)))]);
        let requested = HashMap::from([("c".to_string(), ())]);
        assert_eq!(
            reconcile(&current, &next, &details, &requested),
            Some(vec!["a".into(), "d".into()])
        );
    }

    #[test]
    fn progress_changes_are_applied() {
        let current = vec![item("a", 10.0)];
        let next = vec![item("a", 50.0)];
        let details = HashMap::from([("a".to_string(), Arc::new(stub(&next[0].film)))]);
        assert_eq!(
            reconcile(&current, &next, &details, &HashMap::<String, ()>::new()),
            Some(vec![])
        );
    }

    #[test]
    fn cards_prefer_details_and_fall_back_to_the_stub() {
        let items = vec![item("a", 25.0), item("b", 50.0)];
        let mut enriched = stub(&items[0].film);
        enriched.description = Some("plot".into());
        let details = HashMap::from([("a".to_string(), Arc::new(enriched))]);
        let cards = build_cards(&items, &details, "2026-01-01");
        assert_eq!(cards[0].film.description.as_deref(), Some("plot"));
        assert_eq!(cards[1].film.description, None);
        assert_eq!(cards[1].film.name, "B");
        assert_eq!((cards[0].progress, cards[1].progress), (0.25, 0.5));
    }
}
