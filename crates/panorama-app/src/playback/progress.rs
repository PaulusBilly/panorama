use super::{
    model::{PlaybackModel, Status},
    selection::PlaybackSelection,
};
use crate::{
    party::{copies::is_party_only, share::is_shared},
    services::Services,
};
use futures::future::BoxFuture;
use panorama_core::{
    addons::{Kind, StreamSource},
    discord::{DiscordPlayback, PlaybackState, discord_artwork},
    stremio::{FilmMeta, PlaybackSample, PlaybackTarget},
};
use std::sync::Arc;

pub enum Progress {
    Begin(Box<PlaybackSelection>, f64),
    Sample(String, PlaybackSample),
    Seek(String, PlaybackSample),
    Finish(String),
    Stop(String),
}

pub trait ProgressSink: Send + Sync + 'static {
    fn send(&self, event: Progress) -> BoxFuture<'_, ()>;
    fn presence(&self, selection: &PlaybackSelection, model: &PlaybackModel);
    fn clear(&self);
}

/// Keeps nothing: a test clip is not something the user watched.
pub struct NoProgress;

impl ProgressSink for NoProgress {
    fn send(&self, _: Progress) -> BoxFuture<'_, ()> {
        Box::pin(std::future::ready(()))
    }
    fn presence(&self, _: &PlaybackSelection, _: &PlaybackModel) {}
    fn clear(&self) {}
}

pub struct CoreProgress {
    services: Arc<Services>,
    /// The latest position sample that found the session busy; it goes out before the next
    /// event that gets the session.
    held: std::sync::Mutex<Option<(String, PlaybackSample)>>,
    /// The episode playing and where it got to, for its own place in the show.
    episode: std::sync::Mutex<Option<Episode>>,
}

struct Episode {
    show: String,
    video_id: String,
    last: Option<PlaybackSample>,
}

impl CoreProgress {
    pub fn new(services: Arc<Services>) -> Self {
        Self {
            services,
            held: Default::default(),
            episode: Default::default(),
        }
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Option<(String, PlaybackSample)>> {
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl CoreProgress {
    /// Keeps the show's release and each episode's place on this computer.
    fn note_episode(&self, event: &Progress) {
        let mut playing = self
            .episode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match event {
            Progress::Begin(selection, _) => {
                let show = &selection.film.id;
                let episode = *show != selection.video_id
                    && selection.film.kind != Kind::Movie
                    && !is_shared(show);
                *playing = episode.then(|| Episode {
                    show: show.clone(),
                    video_id: selection.video_id.clone(),
                    last: None,
                });
                let addon = selection.groups.get(selection.source.group);
                // A copy from a party says nothing about what this person's addons offer.
                if episode && addon.is_some_and(|group| !is_party_only(group.addon.as_str())) {
                    let group = selection
                        .selected()
                        .and_then(|source| source.stream.behavior_hints.binge_group.clone());
                    (self.services).update_series_habits(show, |habits| habits.binge_group = group);
                }
            }
            Progress::Sample(id, sample) | Progress::Seek(id, sample) => {
                if let Some(episode) = playing.as_mut().filter(|episode| episode.show == *id) {
                    episode.last = Some(*sample);
                }
            }
            Progress::Finish(id) => {
                // The episode stays named: Replay can leave a new place in it.
                if let Some(episode) = playing.as_mut().filter(|episode| episode.show == *id) {
                    episode.last = None;
                    self.services
                        .update_episode_resumes(id, |kept| kept.forget(&episode.video_id));
                }
            }
            Progress::Stop(id) => {
                if let Some(episode) = playing.take_if(|episode| episode.show == *id)
                    && let Some(last) = episode.last
                {
                    self.services.update_episode_resumes(id, |kept| {
                        kept.leave(&episode.video_id, last.time_secs, last.duration_secs)
                    });
                }
            }
        }
    }
}

/// The addon a play is recorded under and the stream recorded with it: the installed addon it
/// came from, or for a copy that came with a party, the metadata addon. The core stores the
/// stream, and a party's carries someone else's account, so a stand-in goes in its place.
fn recorded(
    addon: &str,
    installed: Option<url::Url>,
    meta_base: &url::Url,
    source: &StreamSource,
) -> Option<(url::Url, StreamSource)> {
    if !is_party_only(addon) {
        return Some((installed?, source.clone()));
    }
    let stand_in = StreamSource {
        stream: serde_json::from_value(serde_json::json!({ "url": "https://party.invalid/" }))
            .ok()?,
        name: None,
        title: None,
        description: None,
    };
    Some((meta_base.clone(), stand_in))
}

impl ProgressSink for CoreProgress {
    fn send(&self, event: Progress) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.note_episode(&event);
            // Kept locally whether or not anyone is signed in: the next resume opens it again. A
            // file shared in a party is gone with it.
            if let Progress::Begin(selection, _) = &event
                && !is_shared(&selection.film.id)
            {
                let previous = self.services.last_source(&selection.video_id);
                let now = crate::services::now_ms();
                let route = super::selection::current_route();
                if let Some(source) = super::selection::LastSource::with_link(
                    selection,
                    previous.as_ref(),
                    now,
                    route,
                ) {
                    self.services.remember_source(&selection.video_id, &source);
                }
            }
            let Some(session) = &self.services.session else {
                return;
            };
            let session = match &event {
                // Samples arrive many times a minute, and account work can hold the session
                // across a network call. Waiting for it here would stall the player's events.
                Progress::Sample(id, sample) => match session.try_lock() {
                    Ok(session) => session,
                    Err(_) => {
                        *self.held() = Some((id.clone(), *sample));
                        return;
                    }
                },
                _ => session.lock().await,
            };
            let held = self.held().take();
            if !session.is_signed_in() {
                return;
            }
            // Sent even before a newer sample, so a pause made while the session was busy still
            // counts as one.
            if let Some((id, sample)) = held {
                session.report_progress(&id, sample);
            }
            match event {
                Progress::Begin(selection, seconds) => {
                    // The host's own file is in nobody's catalog.
                    if is_shared(&selection.film.id) {
                        return;
                    }
                    let Some(source) = selection.selected() else {
                        return;
                    };
                    let Some(client) = &self.services.addons else {
                        return;
                    };
                    let Some(group) = selection.groups.get(selection.source.group) else {
                        return;
                    };
                    let installed = session.installed_addons();
                    let from = installed.iter().find(|descriptor| {
                        client
                            .addon_key(descriptor)
                            .is_ok_and(|key| key == group.addon)
                    });
                    let from = from.map(|from| from.as_core().transport_url.clone());
                    let meta_base = selection.meta_base.clone().or_else(|| {
                        url::Url::parse("https://v3-cinemeta.strem.io/manifest.json").ok()
                    });
                    let Some(meta_base) = meta_base else {
                        return;
                    };
                    let Some((stream_base, source)) =
                        recorded(group.addon.as_str(), from, &meta_base, source)
                    else {
                        return;
                    };
                    let _ = session.begin_playback(
                        PlaybackTarget {
                            film: FilmMeta {
                                id: selection.film.id.clone(),
                                kind: selection.film.kind,
                                name: selection.film.name.clone(),
                                poster: selection.film.poster.clone(),
                            },
                            video_id: selection.video_id.clone(),
                            stream: source.stream,
                            meta_base,
                            stream_base,
                        },
                        seconds,
                    );
                }
                Progress::Sample(id, sample) => {
                    session.report_progress(&id, sample);
                }
                Progress::Seek(id, sample) => {
                    session.report_seek(&id, sample);
                }
                Progress::Finish(id) => {
                    session.finish(&id);
                }
                Progress::Stop(id) => {
                    session.stop_playback(&id);
                }
            }
        })
    }

    fn presence(&self, selection: &PlaybackSelection, model: &PlaybackModel) {
        let Some(presence) = &self.services.discord else {
            return;
        };
        // The name of someone's own file is not for Discord.
        if is_shared(&selection.film.id)
            || !matches!(model.status, Status::Ready | Status::Buffering)
        {
            presence.clear();
            return;
        }
        let film = &selection.film;
        presence.update(DiscordPlayback {
            film_id: film.id.clone(),
            kind: film.kind,
            title: film.name.clone(),
            episode: super::source::episode(selection),
            year: film.release_info.clone(),
            director_tmdb_id: None,
            director: film.director.first().cloned(),
            artwork: discord_artwork(&[
                film.background.as_ref().map(|url| url.as_str()),
                film.poster.as_ref().map(|url| url.as_str()),
            ]),
            time: model.time.unwrap_or(0.0),
            duration: model.duration.unwrap_or(0.0),
            state: if model.status == Status::Buffering {
                PlaybackState::Buffering
            } else if model.paused {
                PlaybackState::Paused
            } else {
                PlaybackState::Playing
            },
        });
    }

    fn clear(&self) {
        if let Some(presence) = &self.services.discord {
            presence.clear();
        }
    }
}

#[cfg(test)]
#[path = "progress_tests.rs"]
mod tests;
