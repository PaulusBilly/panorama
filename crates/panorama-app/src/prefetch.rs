//! Warming a film's details and artwork once the pointer rests on its card.
use crate::{app_state::AppState, performance::Hover};
use futures::StreamExt;
use gpui::{App, Entity, Task, Window};
use panorama_core::{
    addons::{FilmDetails, ResourceEvent},
    net::Priority,
};
use std::{collections::HashSet, time::Duration};

/// Long enough that sweeping across a row asks the addons for nothing.
const INTENT: Duration = Duration::from_millis(120);
/// Sources cost a slow request to every stream addon, so they wait for a real pause.
const SOURCE_INTENT: Duration = Duration::from_millis(300);
/// Added to it before giving up another film's lookup for this one, whose requests are spent.
const REPLACE_INTENT: Duration = Duration::from_millis(700);

/// Which films are warm this session, and the one being warmed. Moving to another card drops
/// the task, cancelling its requests, so at most one film is ever being fetched.
#[derive(Default)]
pub struct Prefetch {
    warmed: HashSet<String>,
    current: Option<(String, Task<()>)>,
    pause: Option<Task<()>>,
}

impl Prefetch {
    fn wants(&self, id: &str) -> bool {
        !self.warmed.contains(id)
            && self
                .current
                .as_ref()
                .is_none_or(|(current, _)| current != id)
    }

    /// The user chose: drops what is being fetched ahead for any film but the one `video`
    /// belongs to.
    pub fn settle(&mut self, video: Option<&str>) {
        self.pause = None;
        let chosen = |film: &str| {
            video.is_some_and(|video| {
                video
                    .strip_prefix(film)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
            })
        };
        if self.current.as_ref().is_some_and(|(film, _)| !chosen(film)) {
            self.current = None;
        }
    }
}

/// Details and the foreign title land in the store and artwork on disk, where the film page
/// finds them. A longer pause also starts the source lookup, which the page then joins. How far
/// this goes depends on the performance profile; a click fetches all of it regardless.
pub fn hovered(
    state: &Entity<AppState>,
    films: &[FilmDetails],
    index: usize,
    window: &Window,
    cx: &mut App,
) {
    let Some(film) = films.get(index) else {
        return;
    };
    let (kind, id) = (film.kind, film.id.as_str());
    let banner = crate::image_cache::bucket(
        f32::from(window.viewport_size().width),
        window.scale_factor(),
    );
    let hover = |state: &AppState| {
        state.services.as_ref().map_or(Hover::Off, |services| {
            services.performance.decision().hover()
        })
    };
    state.update(cx, |state, cx| {
        if hover(state) == Hover::Off {
            return;
        }
        let film = id.to_owned();
        state.prefetch.pause = Some(cx.spawn(async move |state, cx| {
            cx.background_executor().timer(SOURCE_INTENT).await;
            let waiting =
                state.update(cx, |state, cx| !state.hover_sources(kind, &film, false, cx));
            if waiting.unwrap_or(false) {
                cx.background_executor().timer(REPLACE_INTENT).await;
                let _ = state.update(cx, |state, cx| state.hover_sources(kind, &film, true, cx));
            }
        }));
        if !state.prefetch.wants(id) {
            return;
        }
        let Some(services) = state.services.clone() else {
            return;
        };
        let film = id.to_owned();
        let neighbours: Vec<_> = [index.checked_add(1), index.checked_sub(1)]
            .into_iter()
            .flatten()
            .filter_map(|index| films.get(index).cloned())
            .collect();
        let task = cx.spawn(async move |state, cx| {
            cx.background_executor().timer(INTENT).await;
            let (_job, mut events) = services.details_as(Priority::Speculative, kind, film.clone());
            let mut details = None;
            while let Some(event) = events.next().await {
                if let ResourceEvent::CacheHit(meta) | ResourceEvent::Fresh(meta) = event {
                    details = Some(meta);
                }
            }
            let mut title = services.titles_as(Priority::Speculative, kind, film.clone(), false);
            if let Some(details) = details {
                let mut artwork = services.warm_artwork(&details, banner);
                let _ = (&mut artwork.0).await;
            }
            let _ = (&mut title.0).await;
            let _ = state.update(cx, |state, _| {
                state.prefetch.warmed.insert(film);
            });
            for film in neighbours {
                let idle = state.read_with(cx, |state, _| {
                    hover(state) == Hover::Neighbours && state.player.is_none()
                });
                if !idle.unwrap_or(false) {
                    return;
                }
                let mut artwork = services.warm_artwork(&film, banner);
                let _ = (&mut artwork.0).await;
            }
        });
        state.prefetch.current = Some((id.to_owned(), task));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_film_is_warmed_once_and_only_one_at_a_time_runs() {
        let mut prefetch = Prefetch::default();
        assert!(prefetch.wants("a"));
        prefetch.current = Some(("a".into(), Task::ready(())));
        assert!(!prefetch.wants("a"));
        assert!(prefetch.wants("b"));
        prefetch.warmed.insert("a".into());
        prefetch.current = None;
        assert!(!prefetch.wants("a"));
    }

    #[test]
    fn choosing_a_film_keeps_only_its_own_prefetch() {
        let mut prefetch = Prefetch::default();
        for (chosen, kept) in [
            (Some("tt1"), true),
            (Some("tt1:1:1"), true),
            (Some("tt12"), false),
            (None, false),
        ] {
            prefetch.current = Some(("tt1".into(), Task::ready(())));
            prefetch.pause = Some(Task::ready(()));
            prefetch.settle(chosen);
            assert_eq!(prefetch.current.is_some(), kept, "{chosen:?}");
            assert!(prefetch.pause.is_none());
        }
    }
}
