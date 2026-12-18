//! Episode directors for series cards. Addons send no director for a series, so cards on screen
//! ask TMDB (with the user's key) one show at a time and redraw as each answer lands.

use crate::services::Services;
use gpui::App;
use panorama_core::addons::{FilmDetails, Kind};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, LazyLock, Mutex},
};

/// Shows remembered at once. Past it the longest asked is forgotten, and asked again if its card
/// comes back.
const REMEMBERED: usize = 500;

#[derive(Default)]
struct Lookup {
    known: HashMap<String, Arc<[String]>>,
    asked: HashSet<String>,
    /// `asked`, oldest first.
    order: VecDeque<String>,
    queue: VecDeque<(Kind, String)>,
    running: bool,
}

impl Lookup {
    /// Whether `id` is new, remembering it as asked.
    fn ask(&mut self, id: &str) -> bool {
        if !self.asked.insert(id.to_owned()) {
            return false;
        }
        self.order.push_back(id.to_owned());
        while self.order.len() > REMEMBERED {
            if let Some(oldest) = self.order.pop_front() {
                self.asked.remove(&oldest);
                self.known.remove(&oldest);
            }
        }
        true
    }
}

static LOOKUP: LazyLock<Mutex<Lookup>> = LazyLock::new(Mutex::default);

fn lookup() -> std::sync::MutexGuard<'static, Lookup> {
    LOOKUP
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The directors a card shows: the addon's, or the episode directors TMDB has sent for a series.
pub fn names(film: &FilmDetails) -> Option<Arc<[String]>> {
    if !film.director.is_empty() {
        return Some(film.director.clone().into());
    }
    (film.kind != Kind::Movie)
        .then(|| lookup().known.get(&film.id).cloned())
        .flatten()
}

/// Ask once for a series card's directors; nothing happens for films or credited series.
pub fn want(film: &FilmDetails, services: Option<&Arc<Services>>, cx: &mut App) {
    let Some(services) = services else { return };
    if film.kind == Kind::Movie || !film.director.is_empty() {
        return;
    }
    let mut table = lookup();
    if !table.ask(&film.id) {
        return;
    }
    table.queue.push_back((film.kind, film.id.clone()));
    if std::mem::replace(&mut table.running, true) {
        return;
    }
    drop(table);
    let services = services.clone();
    cx.spawn(async move |cx| {
        loop {
            let next = {
                let mut table = lookup();
                let next = table.queue.pop_front();
                table.running = next.is_some();
                next
            };
            let Some((kind, id)) = next else { break };
            // `knows` skips the Wikidata fallback, which has no directors.
            let mut job = services.titles(kind, id.clone(), true);
            let directors = (&mut job.0)
                .await
                .ok()
                .flatten()
                .map(|titles| titles.directors);
            if let Some(directors) = directors.filter(|names| !names.is_empty()) {
                let mut table = lookup();
                if table.asked.contains(&id) {
                    table.known.insert(id, directors.into());
                }
                drop(table);
                cx.update(|cx| cx.refresh_windows());
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forgets_the_longest_asked_shows_past_its_limit() {
        let mut table = Lookup::default();
        for show in 0..REMEMBERED + 10 {
            assert!(table.ask(&format!("tt{show}")));
            table.known.insert(format!("tt{show}"), Arc::from([]));
        }
        assert!(!table.ask("tt20"));
        assert_eq!(
            (table.asked.len(), table.known.len()),
            (REMEMBERED, REMEMBERED)
        );
        assert!(!table.known.contains_key("tt0"));
        // Forgotten, so asked again.
        assert!(table.ask("tt0"));
    }
}
