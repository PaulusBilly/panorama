//! Marking episodes watched by hand, from a show's page rather than the player.
//!
//! The core answers `MarkVideoAsWatched` and `MarkSeasonAsWatched` through its details model,
//! which first downloads the show again from every addon. The page already has the episodes, so
//! the session answers the same actions from those instead, writing the same bits.

use std::marker::PhantomData;

use stremio_core::{
    runtime::msg::{Action, ActionMetaDetails},
    types::{
        library::{LibraryBucket, LibraryItem},
        resource::{MetaItemPreview, SeriesInfo, Video},
    },
};

use super::{
    CoreError, CoreErrorKind, CoreSession, FilmMeta,
    env::PanoramaEnv,
    progress::{core_order, watched_field},
};
use crate::addons::{Airing, Episode, next_after};

/// The shortest length a position at its end reads as [`super::Standing::Ended`] in, for an
/// episode marked without ever playing.
const ENDED_MIN_MILLIS: u64 = 60_000;

/// The show the next mark is for; the core's actions name only an episode or a season.
pub(super) struct Show {
    preview: MetaItemPreview,
    episodes: Vec<Episode>,
    today: String,
}

fn video(episode: &Episode) -> Video {
    let released = episode
        .released
        .as_deref()
        .and_then(|date| chrono::NaiveDate::parse_from_str(date, "%F").ok())
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|at| at.and_utc());
    Video {
        id: episode.id.clone(),
        title: episode.title.clone(),
        released,
        overview: None,
        thumbnail: None,
        streams: vec![],
        series_info: episode.numbered.then_some(SeriesInfo {
            season: episode.season,
            episode: episode.number,
        }),
        trailer_streams: vec![],
    }
}

impl Show {
    /// The library item with the action's episodes marked, or `None` for any other action.
    pub(super) fn apply(
        &self,
        library: &LibraryBucket,
        action: &ActionMetaDetails,
    ) -> Option<LibraryItem> {
        let mut item = library
            .items
            .get(&self.preview.id)
            .cloned()
            .unwrap_or_else(|| LibraryItem::from((&self.preview, PhantomData::<PanoramaEnv>)));
        let field = watched_field(&item.state, &core_order(&self.episodes))?;
        let (ids, watched) = match action {
            ActionMetaDetails::MarkVideoAsWatched(video, watched) => {
                item.mark_video_as_watched::<PanoramaEnv>(&field, video, *watched);
                (vec![video.id.clone()], *watched)
            }
            ActionMetaDetails::MarkSeasonAsWatched(season, watched) => {
                let airing = Airing::on(&self.episodes, &self.today);
                let videos: Vec<Video> = self
                    .episodes
                    .iter()
                    .filter(|episode| episode.season == *season)
                    // Unmarking clears everything; marking skips what cannot have been seen.
                    .filter(|episode| !*watched || airing.aired(episode))
                    .map(video)
                    .collect();
                item.mark_videos_as_watched::<PanoramaEnv>(
                    &field,
                    videos.iter().collect(),
                    *watched,
                );
                (videos.into_iter().map(|video| video.id).collect(), *watched)
            }
            _ => return None,
        };
        // Marking the episode Continue Watching points at moves it on, as finishing it does.
        if watched
            && let Some(at) = item.state.video_id.clone()
            && ids.contains(&at)
        {
            let field = watched_field(&item.state, &core_order(&self.episodes))?;
            let mut next = next_after(&self.episodes, &at, &self.today);
            while let Some(episode) = next.filter(|episode| field.get_video(&episode.id)) {
                next = next_after(&self.episodes, &episode.id, &self.today);
            }
            match next {
                Some(episode) => item.advance_to_video(&episode.id),
                // Nothing left to see yet. Resting at the end of the last one out keeps the
                // show, so a later episode is offered once it airs.
                None => {
                    let mut last = at;
                    while let Some(episode) = next_after(&self.episodes, &last, &self.today) {
                        last.clone_from(&episode.id);
                    }
                    item.state.video_id = Some(last);
                    item.state.duration = item.state.duration.max(ENDED_MIN_MILLIS);
                    item.state.time_offset = item.state.duration;
                }
            }
        } else if !watched
            && let Some(at) = item.state.video_id.as_deref()
            && ids.iter().any(|id| id == at)
        {
            item.state.time_offset = 0;
        }
        Some(item)
    }
}

impl CoreSession {
    fn mark(
        &self,
        film: &FilmMeta,
        episodes: &[Episode],
        today: &str,
        action: ActionMetaDetails,
    ) -> Result<(), CoreError> {
        let running = self.signed_in_running()?;
        // The mark is applied later, where a refusal could not be reported.
        let unreadable = {
            let model = running.runtime.model().unwrap_or_else(|p| p.into_inner());
            let item = model.ctx.inner.library.items.get(&film.id);
            item.is_some_and(|item| watched_field(&item.state, &core_order(episodes)).is_none())
        };
        if unreadable {
            return Err(CoreErrorKind::Other.into());
        }
        *running.marking.lock().unwrap_or_else(|p| p.into_inner()) = Some(Show {
            preview: film.preview()?,
            episodes: episodes.to_vec(),
            today: today.to_owned(),
        });
        running.dispatch_to(None, Action::MetaDetails(action));
        Ok(())
    }

    /// Marks one episode watched or not. `episodes` is the whole show as its page lists it and
    /// `today` is `YYYY-MM-DD`. The change lands asynchronously, as `CoreChange::LibraryChanged`.
    pub fn mark_episode_watched(
        &self,
        film: &FilmMeta,
        episodes: &[Episode],
        id: &str,
        watched: bool,
        today: &str,
    ) -> Result<(), CoreError> {
        let Some(episode) = episodes.iter().find(|episode| episode.id == id) else {
            return Ok(());
        };
        let action = ActionMetaDetails::MarkVideoAsWatched(video(episode), watched);
        self.mark(film, episodes, today, action)
    }

    /// Like [`CoreSession::mark_episode_watched`] for every episode of a season that is out.
    pub fn mark_season_watched(
        &self,
        film: &FilmMeta,
        episodes: &[Episode],
        season: u32,
        watched: bool,
        today: &str,
    ) -> Result<(), CoreError> {
        let action = ActionMetaDetails::MarkSeasonAsWatched(season, watched);
        self.mark(film, episodes, today, action)
    }
}
