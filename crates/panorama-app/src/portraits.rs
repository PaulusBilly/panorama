//! Portraits of the people on screen and how much they directed, from TMDB, asked for as they scroll into view. Follows
//! `artwork`: each name is asked once, newest first, and windows redraw as answers land.
use crate::services::Services;
use gpui::App;
use panorama_core::{credits::fold_name, net::Priority, tmdb::PersonProfile};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use url::Url;

/// Lookups running at once; each is two requests.
const AT_ONCE: usize = 4;
/// People remembered at once. Past it the table starts over; answers stay in the store.
const REMEMBERED: usize = 2000;
/// A failed lookup is tried again after this long.
const RETRY: Duration = Duration::from_secs(60);

/// What TMDB has on someone, nothing when it doesn't know them or couldn't be asked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub portrait: Option<Url>,
    /// How many films and series they directed.
    pub directed: Option<usize>,
}

impl From<PersonProfile> for Found {
    fn from(person: PersonProfile) -> Self {
        let directed = person
            .credits
            .iter()
            .filter(|credit| credit.roles.iter().any(|role| role == "Director"))
            .count();
        Self {
            portrait: person.portrait,
            directed: (directed > 0).then_some(directed),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Lookup {
    Pending,
    Settled(Found),
}

enum Answer {
    Waiting,
    Found(Found),
    Failed(Instant),
}

#[derive(Default)]
struct Table {
    known: HashMap<String, Answer>,
    /// Newest last, and answered first.
    queue: Vec<String>,
    running: usize,
    /// The first photo that loaded for each person. Another source's, coming later, doesn't
    /// replace a face already on screen.
    first: HashMap<String, Url>,
}

impl Table {
    /// What to show for `name`, and whether it was queued just now.
    fn ask(&mut self, name: &str, now: Instant) -> (Lookup, bool) {
        let key = fold_name(name);
        match self.known.get(&key) {
            Some(Answer::Waiting) => return (Lookup::Pending, false),
            Some(Answer::Found(found)) => return (Lookup::Settled(found.clone()), false),
            Some(Answer::Failed(at)) if now.duration_since(*at) < RETRY => {
                return (Lookup::Settled(Found::default()), false);
            }
            Some(Answer::Failed(_)) | None => {}
        }
        if self.known.len() >= REMEMBERED {
            self.known.clear();
            self.queue.clear();
            self.first.clear();
        }
        self.known.insert(key, Answer::Waiting);
        self.queue.push(name.to_owned());
        (Lookup::Pending, true)
    }
}

static TABLE: LazyLock<Mutex<Table>> = LazyLock::new(Mutex::default);

fn table() -> std::sync::MutexGuard<'static, Table> {
    TABLE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The photo already shown of someone, to go on showing.
pub fn first(name: &str) -> Option<Url> {
    table().first.get(&fold_name(name)).cloned()
}

/// Notes that `photo` loaded for someone, if none had.
pub fn loaded(name: &str, photo: &Url) {
    table()
        .first
        .entry(fold_name(name))
        .or_insert_with(|| photo.clone());
}

/// What TMDB has on someone on screen, asking TMDB the first time.
pub fn lookup(name: &str, services: Option<&Arc<Services>>, cx: &mut App) -> Lookup {
    let Some(services) = services else {
        return Lookup::Pending;
    };
    let mut held = table();
    let (found, asked) = held.ask(name, Instant::now());
    let start = asked && held.running < AT_ONCE;
    held.running += usize::from(start);
    drop(held);
    if start {
        let services = services.clone();
        cx.spawn(async move |cx| {
            loop {
                let next = {
                    let mut table = table();
                    let next = table.queue.pop();
                    table.running -= usize::from(next.is_none());
                    next
                };
                let Some(name) = next else { break };
                let mut job = services.person(Priority::Visible, name.clone());
                let answer = match (&mut job.0).await.ok().flatten() {
                    Some(person) => Answer::Found(person.map(Found::from).unwrap_or_default()),
                    None => Answer::Failed(Instant::now()),
                };
                table().known.insert(fold_name(&name), answer);
                cx.update(|cx| cx.refresh_windows());
            }
        })
        .detach();
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn someone_is_asked_for_once_and_again_after_a_failure() {
        let (mut table, now) = (Table::default(), Instant::now());
        assert_eq!(table.ask("Agnès Varda", now), (Lookup::Pending, true));
        assert_eq!(table.ask("Agnes Varda", now), (Lookup::Pending, false));
        table.known.insert("agnesvarda".into(), Answer::Failed(now));
        assert_eq!(
            table.ask("Agnès Varda", now),
            (Lookup::Settled(Found::default()), false)
        );
        assert_eq!(
            table.ask("Agnès Varda", now + RETRY),
            (Lookup::Pending, true)
        );
        table
            .known
            .insert("agnesvarda".into(), Answer::Found(Found::default()));
        assert_eq!(
            table.ask("Agnès Varda", now + RETRY * 5),
            (Lookup::Settled(Found::default()), false)
        );
    }
}
