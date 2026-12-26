use futures::{
    FutureExt, SinkExt, StreamExt,
    channel::mpsc,
    stream::{self, FuturesUnordered},
};
use serde::{Deserialize, Serialize};
use stremio_core::types::addon::{ResourcePath, ResourceResponse};

use super::{
    AddonClient, AddonKey, DetailsStream, FailureKind, FilmDetails, Installation, Kind,
    ResourceEvent, StreamGroup, StreamState, StreamsEvent, StreamsStream, SubtitleSource,
    SubtitlesStream, VideoFile, delivery, sanitize, supports,
};
use crate::{net::Priority, store::Key, stremio::Descriptor};
use std::{sync::Arc, time::Duration};

/// Aggregating addons such as AIOStreams can take this long on a slow link; one answering
/// sooner still shows its sources at once.
pub(super) const STREAM_SECONDS: u64 = 60;

/// When an addon still silent counts as late, though it keeps being asked.
const SLOW_SECONDS: u64 = 25;

/// How long the first subtitle files wait for the other addons' once one addon has any. Addons
/// that all answer usually do so within this, and then their files keep the account's order.
const SUBTITLE_GRACE: Duration = Duration::from_secs(2);

/// How long saved details stand in for asking again. A film's hardly change; a show gains
/// episodes, though addons list them before they air.
pub(super) const fn fresh_for(kind: Kind) -> Duration {
    const DAY: u64 = 24 * 60 * 60;
    Duration::from_secs(match kind {
        Kind::Movie => 3 * DAY,
        _ => DAY,
    })
}

#[derive(Serialize, Deserialize)]
struct CachedMeta {
    addon: AddonKey,
    details: FilmDetails,
}

impl AddonClient {
    /// The transport URL of the addon that supplied the cached metadata, for the core's
    /// playback target. It can carry addon credentials, so it must never be logged.
    pub async fn metadata_base(
        &self,
        addons: &[Descriptor],
        kind: Kind,
        film_id: &str,
    ) -> Option<url::Url> {
        if !sanitize::valid_id(film_id) {
            return None;
        }
        let cached = self
            .read::<CachedMeta>(Key::typed_meta(kind.stremio(), film_id).ok()?)
            .await
            .ok()??;
        if cached.details.id != film_id {
            return None;
        }
        let cinemeta = self.cinemeta();
        self.installations(addons)
            .chain(film_id.starts_with("tt").then_some(cinemeta))
            .find(|addon| addon.key == cached.addon)
            .map(|addon| addon.descriptor.transport_url.clone())
    }

    /// Delivers cached metadata then tries the explicit or persisted preferred addon,
    /// matching installed meta resources, and Cinemeta for IMDb IDs, with 15s deadlines.
    /// With nothing cached, one that is silent does not hold up the next: see
    /// [`Self::first_good`]. There is one `Fresh`, from the addon whose answer is cached.
    /// A client [`Self::reusing`] what it has ends after `CacheHit` when that is recent.
    /// `kind` is the title's own type; the returned details carry its episodes.
    pub fn details(
        &self,
        addons: &[Descriptor],
        kind: Kind,
        film_id: &str,
        preferred: Option<AddonKey>,
    ) -> DetailsStream {
        let client = self.for_request();
        let addons = addons.to_vec();
        let id = film_id.to_owned();
        delivery(&self.runtime, move |mut sender| {
            async move {
                if !sanitize::valid_id(&id) {
                    let _ = sender
                        .send(ResourceEvent::Failed(FailureKind::InvalidInput))
                        .await;
                    return;
                }
                let Ok(key) = Key::typed_meta(kind.stremio(), &id) else {
                    let _ = sender
                        .send(ResourceEvent::Failed(FailureKind::InvalidInput))
                        .await;
                    return;
                };
                let installed = client.installations(&addons).collect::<Vec<_>>();
                let cinemeta = client.cinemeta();
                let mut shown = None;
                // The answer shown and its age come from one read, or a newer one saved in between
                // would make an old one look recent.
                let recent = match client.reuse {
                    true => client.read_newer(key.clone(), fresh_for(kind)).await,
                    false => None,
                };
                let is_recent = recent.is_some();
                let saved = match recent {
                    Some(recent) => Ok(Some(recent)),
                    None => client.read::<CachedMeta>(key.clone()).await,
                };
                match saved {
                    Ok(Some(cached))
                        if cached.details.id == id
                            && (installed.iter().any(|addon| addon.key == cached.addon)
                                || (id.starts_with("tt") && cached.addon == cinemeta.key)) =>
                    {
                        if sender
                            .send(ResourceEvent::CacheHit(cached.details))
                            .await
                            .is_err()
                        {
                            return;
                        }
                        shown = Some(cached.addon);
                    }
                    _ => {}
                }
                let preferred = match preferred {
                    Some(preferred) => Some(preferred),
                    None => match Key::pref("metaAddon") {
                        Ok(key) => client.read::<AddonKey>(key).await.ok().flatten(),
                        Err(_) => None,
                    },
                };
                let path = ResourcePath::without_extra("meta", kind.stremio(), &id);
                let mut plan = installed
                    .iter()
                    .filter(|addon| supports(addon, &path, false))
                    .cloned()
                    .collect::<Vec<_>>();
                if let Some(preferred) = preferred.and_then(|key| {
                    installed
                        .iter()
                        .find(|addon| addon.key == key && supports(addon, &path, true))
                }) {
                    plan.retain(|addon| addon.key != preferred.key);
                    plan.insert(0, preferred.clone());
                }
                if id.starts_with("tt") && !plan.iter().any(|addon| addon.key == cinemeta.key) {
                    plan.push(cinemeta);
                }
                // Another addon's answer stood in for the first choice's, which may have one now.
                if is_recent
                    && shown.is_some()
                    && shown.as_ref() == plan.first().map(|addon| &addon.key)
                {
                    return;
                }
                let plan = plan
                    .into_iter()
                    .map(|addon| (addon, path.clone()))
                    .collect::<Vec<_>>();
                // A page already shown, or a guess nobody waits for, is worth the preferred
                // addon's whole deadline.
                let patient = if shown.is_some() || client.class.priority() == Priority::Speculative
                {
                    plan.len()
                } else {
                    0
                };
                let found = client
                    .first_good(&plan, patient, |place, response| {
                        film(response, &plan[place].0, &id)
                    })
                    .await;
                match found {
                    Ok((place, details)) => {
                        let cached = CachedMeta {
                            addon: plan[place].0.key.clone(),
                            details: details.clone(),
                        };
                        let saved = client.write(key, &cached).await;
                        let _ = sender.send(ResourceEvent::Fresh(details)).await;
                        if let Err(kind) = saved {
                            let _ = sender.send(ResourceEvent::Failed(kind)).await;
                        }
                    }
                    Err(kind) => {
                        let _ = sender.send(ResourceEvent::Failed(kind)).await;
                    }
                }
            }
            .boxed()
        })
    }

    /// Subtitle files from every addon offering them for the video, queried concurrently with
    /// 10s deadlines. An addon that fails adds nothing: subtitles never hold up playback.
    /// The first files come together in account order, at most [`SUBTITLE_GRACE`] after the
    /// first addon with any; those of a slower one follow on their own.
    /// `video_id` is the film's ID, or an episode's `Video.id`, passed on untouched.
    pub fn subtitles(&self, addons: &[Descriptor], kind: Kind, video_id: &str) -> SubtitlesStream {
        if !sanitize::valid_id(video_id) {
            return stream::empty().boxed();
        }
        let path = ResourcePath::without_extra("subtitles", kind.stremio(), video_id);
        self.subtitles_at(addons, path)
    }

    /// Subtitle files for the file that plays, as Stremio asks once a video has loaded: with
    /// its OpenSubtitles hash, size and name, so a subtitle addon can answer with files made
    /// for this very release, which are already in sync. Delivered as [`Self::subtitles`] does.
    /// Nothing is asked when `file` names nothing.
    pub fn subtitles_for(
        &self,
        addons: &[Descriptor],
        kind: Kind,
        video_id: &str,
        file: &VideoFile,
    ) -> SubtitlesStream {
        if !sanitize::valid_id(video_id) {
            return stream::empty().boxed();
        }
        let extra = file.extra();
        if extra.is_empty() {
            return stream::empty().boxed();
        }
        let path = ResourcePath::with_extra("subtitles", kind.stremio(), video_id, &extra);
        self.subtitles_at(addons, path)
    }

    fn subtitles_at(&self, addons: &[Descriptor], path: ResourcePath) -> SubtitlesStream {
        let client = self.clone();
        let plan = self
            .installations(addons)
            .filter(|addon| supports(addon, &path, false))
            .collect::<Vec<_>>();
        // Room for every addon's answer, so files nobody took yet hold up no request.
        let (mut sender, receiver) = mpsc::channel(plan.len());
        let task = self.runtime.spawn(async move {
            let mut pending = plan
                .iter()
                .enumerate()
                .map(|(index, addon)| {
                    let request = client.request(addon, path.clone(), 10);
                    async move {
                        let files = request.await.and_then(|response| {
                            sanitize::subtitles(response, &addon.descriptor.manifest.name)
                        });
                        (index, files.unwrap_or_default())
                    }
                })
                .collect::<FuturesUnordered<_>>();
            let mut first = std::collections::BTreeMap::<usize, Vec<SubtitleSource>>::new();
            let mut until = None;
            loop {
                let answer = match until {
                    None => pending.next().await,
                    Some(until) => tokio::time::timeout_at(until, pending.next())
                        .await
                        .unwrap_or(None),
                };
                let Some((index, files)) = answer else { break };
                if !files.is_empty() {
                    first.insert(index, files);
                    until.get_or_insert_with(|| tokio::time::Instant::now() + SUBTITLE_GRACE);
                }
            }
            let mut files = first.into_values().flatten().collect::<Vec<_>>();
            loop {
                if !files.is_empty() && sender.try_send(files).is_err() {
                    return;
                }
                let Some((_, late)) = pending.next().await else {
                    return;
                };
                files = late;
            }
        });
        Box::pin(super::EventReceiver { receiver, task })
    }

    /// Queries matching stream resources concurrently, with isolated 60s deadlines and a
    /// [`StreamsEvent::Slow`] once all that remain have taken 25s.
    /// Links are never cached; an unrecognized film explicitly yields `NoSources`.
    /// `video_id` is the film's ID, or an episode's `Video.id`, passed on untouched.
    pub fn streams(&self, addons: &[Descriptor], kind: Kind, video_id: &str) -> StreamsStream {
        let client = self.clone();
        let id = video_id.to_owned();
        let installed = self.installations(addons).collect::<Vec<_>>();
        delivery(&self.runtime, move |mut sender| {
            async move {
                if !sanitize::valid_id(&id) {
                    let _ = sender
                        .send(StreamsEvent::Failed(FailureKind::InvalidInput))
                        .await;
                    return;
                }
                let path = ResourcePath::without_extra("stream", kind.stremio(), &id);
                let plan = installed
                    .into_iter()
                    .filter(|addon| supports(addon, &path, false))
                    .collect::<Vec<_>>();
                if plan.is_empty() {
                    let _ = sender.send(StreamsEvent::NoSources).await;
                    return;
                }
                let mut answered = vec![None; plan.len()];
                let mut late = plan
                    .iter()
                    .map(|addon| StreamGroup {
                        addon: addon.key.clone(),
                        name: sanitize::text(&addon.descriptor.manifest.name, 300),
                        embedded: false,
                        state: StreamState::Failed(FailureKind::Timeout),
                    })
                    .map(|group| (false, group))
                    .collect::<Vec<_>>();
                let (overdue, mut overdue_at) = futures::channel::mpsc::unbounded();
                let requests = plan.into_iter().enumerate().map(|(index, addon)| {
                    let client = client.clone();
                    let path = path.clone();
                    let overdue = overdue.clone();
                    async move {
                        let ask = || async {
                            client
                                .admitted(&addon, path.clone(), STREAM_SECONDS)
                                .await
                                .and_then(sanitize::sources)
                        };
                        // The deadline and the retry count from when the request may go.
                        let _permit = client.class.admit().await;
                        // A quick failure, as a dropped connection, gets one more try; a
                        // timeout does not, since a second wait would double it.
                        let started = tokio::time::Instant::now();
                        let answer = async {
                            match ask().await {
                                Err(FailureKind::Offline | FailureKind::Network)
                                    if started.elapsed() < Duration::from_secs(5) =>
                                {
                                    tokio::time::sleep(Duration::from_secs(1)).await;
                                    tokio::time::timeout_at(
                                        started + Duration::from_secs(STREAM_SECONDS),
                                        ask(),
                                    )
                                    .await
                                    .unwrap_or(Err(FailureKind::Timeout))
                                }
                                answer => answer,
                            }
                        };
                        tokio::pin!(answer);
                        let on_time = tokio::time::timeout_at(
                            started + Duration::from_secs(SLOW_SECONDS),
                            answer.as_mut(),
                        )
                        .await;
                        let answer = match on_time {
                            Ok(answer) => answer,
                            Err(_) => {
                                let _ = overdue.unbounded_send(index);
                                answer.await
                            }
                        };
                        let state = match answer {
                            Ok(sources) if sources.is_empty() => StreamState::Empty,
                            Ok(sources) => StreamState::Ready(sources),
                            Err(kind) => StreamState::Failed(kind),
                        };
                        (index, state)
                    }
                });
                let mut pending = requests.collect::<FuturesUnordered<_>>();
                loop {
                    let playable = tokio::select! {
                        biased;
                        answer = pending.next() => {
                            let Some((index, state)) = answer else { break };
                            let playable = matches!(state, StreamState::Ready(_));
                            answered[index] = Some(StreamGroup {
                                state,
                                ..late[index].1.clone()
                            });
                            playable
                        }
                        Some(index) = overdue_at.next() => {
                            late[index].0 = true;
                            false
                        }
                    };
                    if pending.is_empty() {
                        continue;
                    }
                    let stalled = std::iter::zip(&answered, &late)
                        .all(|(answer, (late, _))| answer.is_some() || *late);
                    if !(playable || stalled) {
                        continue;
                    }
                    let partial = std::iter::zip(&answered, &late)
                        .filter_map(|(answer, (late, waiting))| {
                            answer.as_ref().or(late.then_some(waiting))
                        })
                        .cloned()
                        .collect();
                    let event = if stalled {
                        StreamsEvent::Slow(Arc::new(partial))
                    } else {
                        StreamsEvent::Groups(Arc::new(partial))
                    };
                    if sender.send(event).await.is_err() {
                        return;
                    }
                }
                let groups = answered.into_iter().flatten().collect::<Vec<_>>();
                let offline = groups
                    .iter()
                    .all(|group| group.state == StreamState::Failed(FailureKind::Offline));
                if offline {
                    if late.iter().any(|(is_late, _)| *is_late) {
                        let _ = sender.send(StreamsEvent::Groups(Arc::new(groups))).await;
                    }
                    let _ = sender
                        .send(StreamsEvent::Failed(FailureKind::Offline))
                        .await;
                } else {
                    let _ = sender.send(StreamsEvent::Groups(Arc::new(groups))).await;
                }
            }
            .boxed()
        })
    }
}

/// The title `id` as `addon` answered it.
fn film(
    response: sanitize::Response,
    addon: &Installation,
    id: &str,
) -> Result<FilmDetails, FailureKind> {
    let ResourceResponse::Meta { meta } = response.core else {
        return Err(FailureKind::InvalidResponse);
    };
    let mut details = sanitize::film(meta.preview, false)
        .filter(|details| details.id == id)
        .ok_or(FailureKind::InvalidResponse)?;
    if details.kind != Kind::Movie {
        details.episodes =
            sanitize::episodes(&meta.videos, &addon.key, &addon.descriptor.manifest.name);
    }
    if !response.credits.director.is_empty() {
        details.director = response.credits.director;
    }
    if !response.credits.cast.is_empty() {
        details.cast = response.credits.cast;
    }
    details.people = response.credits.people;
    if let Some(credits) = response.credits.previews.iter().find(|p| p.id == id) {
        if credits.country.is_some() {
            details.origin_country.clone_from(&credits.country);
        }
        details.original_name.clone_from(&credits.original_name);
    }
    Ok(details)
}
