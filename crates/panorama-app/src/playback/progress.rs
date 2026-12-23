use super::{
    model::{PlaybackModel, Status},
    selection::PlaybackSelection,
};
use crate::{party::share::is_shared, services::Services};
use futures::future::BoxFuture;
use panorama_core::{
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
}

impl CoreProgress {
    pub fn new(services: Arc<Services>) -> Self {
        Self {
            services,
            held: Default::default(),
        }
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Option<(String, PlaybackSample)>> {
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl ProgressSink for CoreProgress {
    fn send(&self, event: Progress) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            // Kept locally whether or not anyone is signed in: the next resume opens it again. A
            // file shared in a party is gone with it.
            if let Progress::Begin(selection, _) = &event
                && !is_shared(&selection.film.id)
            {
                let previous = self.services.last_source(&selection.video_id);
                let now = crate::services::now_ms();
                if let Some(source) =
                    super::selection::LastSource::with_link(selection, previous.as_ref(), now)
                {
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
                    let Some(descriptor) = installed.iter().find(|descriptor| {
                        client
                            .addon_key(descriptor)
                            .is_ok_and(|key| key == group.addon)
                    }) else {
                        return;
                    };
                    let meta_base = selection.meta_base.clone().or_else(|| {
                        url::Url::parse("https://v3-cinemeta.strem.io/manifest.json").ok()
                    });
                    let Some(meta_base) = meta_base else {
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
                            stream: source.stream.clone(),
                            meta_base,
                            stream_base: descriptor.as_core().transport_url.clone(),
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
