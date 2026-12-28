//! Play straight from Home: the player opens at once, and its loader covers the source and
//! subtitle lookups the film page used to run before handing over.
use super::selection::{
    LastSource, PlaybackSelection, SourceRef, StartMode, SubtitleBatch, SubtitleLookup,
    any_playable, automatic, binge_source, binge_sources, keep_places,
};
use crate::{
    app_state::AppState,
    party::copies::{HOST_COPY, LENT_LINK, OWN_TORBOX, PARTY_LINK},
    performance::Taste,
    services::{Job, Services},
};
use futures::{FutureExt, StreamExt};
use gpui::{AsyncApp, Context, Task, WeakEntity};
use panorama_core::{
    addons::{
        AddonKey, FilmDetails, Kind, ResourceEvent, StreamGroup, StreamSource, StreamState,
        StreamsEvent, SubtitlesStream,
    },
    debrid::{ApiKey, FileHint, TorBox},
    net::Priority,
    party::{PartyRelease, ReleaseMetadata},
    stremio::{Descriptor, ResumePoint},
    torrent::TorrentSource,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// How long a friend who holds the host's addon waits for the host's own link before asking
/// their addons instead.
const LINK_WAIT: Duration = Duration::from_secs(3);
/// How long a friend's own TorBox gets to find the host's torrent.
const TORBOX_WAIT: Duration = Duration::from_secs(25);
/// How long a resume holds out for the source it last played from once something else is
/// playable. Debrid labels drift between lookups, and the last source's addon may be the slow
/// one, so waiting for every addon could leave Continue Watching spinning for 25 seconds.
pub(super) const LAST_SOURCE_WAIT: Duration = Duration::from_secs(3);
/// How long the next episode holds out for the release the last one played. A little longer: a
/// change of release can change the picture and the audio mid-show.
pub(super) const BINGE_WAIT: Duration = Duration::from_secs(4);
/// How long a show opened without its episode list waits for one. The list says which file of a
/// season pack to play and what comes next.
const EPISODES_WAIT: Duration = Duration::from_secs(3);

/// Which source a launch starts with.
#[derive(Clone, Debug, Default)]
pub enum Pick {
    /// The source this video last played from, else the best ranked.
    #[default]
    Ranked,
    /// The best stream in this binge group, so an episode continues the last one's release.
    Binge(String),
    /// A guest's copy of what a watch party plays, found among this install's own streams: the
    /// one they agreed to, else the host's own file. Any other copy is theirs to choose.
    Party {
        host: PartyRelease,
        accepted: Option<Box<ReleaseMetadata>>,
    },
}

impl Pick {
    /// The source to start with while addons are still answering; `None` holds out for more.
    pub fn early(
        &self,
        groups: &[StreamGroup],
        last: Option<&LastSource>,
        taste: &Taste,
    ) -> Option<SourceRef> {
        match (self, last) {
            (Self::Binge(group), _) => binge_source(groups, group, taste),
            (
                Self::Party {
                    accepted: Some(mine),
                    ..
                },
                _,
            ) => crate::party::copies::find(mine, groups),
            (Self::Party { host, .. }, _) => hosts_file(host, groups, taste),
            (Self::Ranked, Some(last)) => last.resumes(groups, taste),
            (Self::Ranked, None) => automatic(groups, taste),
        }
    }

    /// The source to start with once every addon has answered.
    pub fn last(
        &self,
        groups: &[StreamGroup],
        last: Option<&LastSource>,
        taste: &Taste,
    ) -> Option<SourceRef> {
        let found = match self {
            // Never the ranking's pick: it may be another cut.
            Self::Party { host, .. } => {
                return self
                    .early(groups, last, taste)
                    .or_else(|| hosts_file(host, groups, taste));
            }
            Self::Ranked | Self::Binge(_) => last.and_then(|last| last.release(groups, taste)),
        };
        found.or_else(|| automatic(groups, taste))
    }

    /// How long to hold out for the wanted source once something else is playable; `None` waits
    /// for every addon. A party copy does: another copy may be another cut.
    pub fn holds_out(&self) -> Option<Duration> {
        match self {
            Self::Ranked => Some(LAST_SOURCE_WAIT),
            Self::Binge(_) => Some(BINGE_WAIT),
            Self::Party { .. } => None,
        }
    }

    /// The source to start with once [`Pick::holds_out`] ran out while addons were still
    /// answering: the same choice as when every addon has answered.
    pub fn after_wait(
        &self,
        groups: &[StreamGroup],
        last: Option<&LastSource>,
        taste: &Taste,
    ) -> Option<SourceRef> {
        match self {
            Self::Party { .. } => None,
            Self::Ranked | Self::Binge(_) => self.last(groups, last, taste),
        }
    }
}

impl Pick {
    /// An episode never played goes on with the release the show was last watched in.
    pub fn or_habit(
        self,
        services: &Services,
        film_id: &str,
        video_id: &str,
        last: Option<&LastSource>,
    ) -> Self {
        match self {
            Self::Ranked if last.is_none() && video_id != film_id => services
                .series_habits(film_id)
                .binge_group
                .map_or(Self::Ranked, Self::Binge),
            pick => pick,
        }
    }

    /// Like [`Pick::last`], for when no more addons will answer. A party release none of this
    /// install's addons offer, but whose host plays a torrent, plays that torrent from a group of
    /// its own appended to `groups`, which are copied only then if anyone else holds them. With
    /// torrents hidden the group is still added, for the guest to choose, but not played.
    pub fn settle(
        &self,
        groups: &mut Arc<Vec<StreamGroup>>,
        last: Option<&LastSource>,
        taste: &Taste,
    ) -> Option<SourceRef> {
        if let Self::Party { host, .. } = self
            && self.last(groups, last, taste).is_none()
            && panorama_core::party::find_exact(host, groups).is_none()
            && let Some(group) = host_copy(host)
        {
            Arc::make_mut(groups).push(group);
            return (!taste.sources.hide_torrents).then_some(SourceRef {
                group: groups.len() - 1,
                stream: 0,
            });
        }
        self.last(groups, last, taste)
    }
}

/// The host's own file among `groups`, unless it is a torrent and the guest hides those.
fn hosts_file(host: &PartyRelease, groups: &[StreamGroup], taste: &Taste) -> Option<SourceRef> {
    let prefs = &taste.sources;
    panorama_core::party::exact(host, groups)
        .find(|(.., source)| prefs.resumes(source))
        .map(|(group, stream, _)| SourceRef { group, stream })
}

/// The host's torrent as a source of its own, when the release names one.
fn host_copy(release: &PartyRelease) -> Option<StreamGroup> {
    let torrent = release.torrent.as_ref()?;
    TorrentSource::from_stream(&torrent.info_hash, torrent.file_idx.map(u32::from), &[]).ok()?;
    let stream = serde_json::json!({
        "infoHash": torrent.info_hash,
        "fileIdx": torrent.file_idx,
    });
    Some(StreamGroup {
        addon: serde_json::from_value::<AddonKey>(HOST_COPY.into()).ok()?,
        name: "Host's copy".into(),
        embedded: false,
        state: StreamState::Ready(vec![StreamSource {
            stream: serde_json::from_value(stream).ok()?,
            name: Some("Host's copy".into()),
            title: None,
            description: None,
        }]),
    })
}

/// A link to the host's file as a source of its own, read as the host's release so it counts
/// as the host's copy. `mark` tells which kind of link it is.
fn link_group(host: &PartyRelease, name: &str, mark: &str, url: &url::Url) -> Option<StreamGroup> {
    let stream = serde_json::json!({
        "url": url.as_str(),
        "behaviorHints": {
            "filename": host.file_name,
            "videoSize": host.file_size,
            "bingeGroup": host.binge_group,
        },
    });
    let mut label = host.label.splitn(3, '\n').map(str::to_owned);
    Some(StreamGroup {
        addon: serde_json::from_value::<AddonKey>(format!("{}{mark}", host.addon).into()).ok()?,
        name: name.into(),
        embedded: false,
        state: StreamState::Ready(vec![StreamSource {
            stream: serde_json::from_value(stream).ok()?,
            name: label.next(),
            title: label.next(),
            description: label.next(),
        }]),
    })
}

/// The host's file found on a friend's own TorBox, named as TorBox names it.
fn torbox_group(file_name: &str, size: u64, url: &url::Url) -> Option<StreamGroup> {
    let stream = serde_json::json!({
        "url": url.as_str(),
        "behaviorHints": { "filename": file_name, "videoSize": size },
    });
    Some(StreamGroup {
        addon: serde_json::from_value::<AddonKey>(OWN_TORBOX.into()).ok()?,
        name: "Your TorBox".into(),
        embedded: false,
        state: StreamState::Ready(vec![StreamSource {
            stream: serde_json::from_value(stream).ok()?,
            name: Some("Your TorBox".into()),
            title: Some(file_name.to_owned()),
            description: None,
        }]),
    })
}

/// A party friend's first tries, before their own addons are asked: the host's own link, when
/// they hold the addon it came from, then the host's torrent on their own TorBox.
async fn host_source(
    state: &WeakEntity<AppState>,
    cx: &mut AsyncApp,
    host: &PartyRelease,
    services: &Arc<Services>,
) -> Option<StreamGroup> {
    let deadline = Instant::now() + LINK_WAIT;
    loop {
        let shared = state
            .read_with(cx, |state, _| {
                state.party.live.as_ref()?.host_source().cloned()
            })
            .ok()
            .flatten()?;
        if let Some(own) = shared.own {
            return link_group(host, "Host's link", PARTY_LINK, &own.url);
        }
        if !shared.expected || Instant::now() >= deadline {
            break;
        }
        cx.background_executor()
            .timer(Duration::from_millis(100))
            .await;
    }
    let key = services
        .store
        .as_deref()
        .and_then(crate::torbox_key::load)?;
    let cached = host.cached.clone()?;
    let hint = FileHint {
        index: cached.file_idx,
        name: host.file_name.clone(),
        size: host.file_size,
    };
    let mut job = Job(services
        .runtime
        .spawn(own_torbox(key, cached.info_hash, hint)));
    let (name, size, url) = (&mut job.0).await.ok().flatten()?;
    torbox_group(&name, size, &url)
}

async fn own_torbox(key: ApiKey, hash: String, hint: FileHint) -> Option<(String, u64, url::Url)> {
    let client = TorBox::new(key).ok()?;
    let file = tokio::time::timeout(TORBOX_WAIT, client.cached_file(&hash, &hint))
        .await
        .ok()?
        .ok()?;
    let url = client.permalink(file.torrent_id, file.file_id).ok()?;
    Some((file.file_name, file.size, url))
}

/// A play started outside the film page, until the player closes.
pub struct Launch {
    /// The film's id, matching the player route.
    pub id: String,
    /// What is playing: the film's id, or an episode's.
    pub video_id: String,
    /// The film and resume point, for the player while it waits and to look again.
    pub film: FilmDetails,
    pub resume: Option<ResumePoint>,
    /// No addon had a playable source: all have answered, or those left are late. A late answer
    /// still starts, and takes this back.
    pub failed: bool,
    /// Why, once failed: what went wrong and at which addon.
    pub problem: Option<(panorama_core::party::Problem, Option<String>)>,
    /// A party guest's copies, when none is certain to be the host's: they choose which one
    /// plays. Its `source` means nothing until then.
    pub choice: Option<Box<PlaybackSelection>>,
    _task: Task<()>,
}

impl Launch {
    /// A launch waiting on a guest's choice, for `--party-preview choose` captures.
    pub fn preview_choice(choice: PlaybackSelection) -> Self {
        Self {
            id: choice.film.id.clone(),
            video_id: choice.video_id.clone(),
            film: choice.film.clone(),
            resume: None,
            failed: false,
            problem: None,
            choice: Some(Box::new(choice)),
            _task: Task::ready(()),
        }
    }

    pub fn choice_for(&self, film_id: &str, video_id: &str) -> Option<&PlaybackSelection> {
        self.choice
            .as_deref()
            .filter(|_| self.id == film_id && self.video_id == video_id)
    }

    /// Takes a late answer while a guest has yet to choose a copy. What `pick` was looking for
    /// ends the wait and plays; anything else joins the copies to choose from.
    fn hear(
        &mut self,
        pick: &Pick,
        groups: &Arc<Vec<StreamGroup>>,
        last: Option<&LastSource>,
        taste: &Taste,
    ) -> Option<PlaybackSelection> {
        let choice = self.choice.as_mut()?;
        choice.groups = keep_places(&choice.groups, groups.clone());
        choice.source = pick.last(&choice.groups, last, taste)?;
        self.choice.take().map(|choice| *choice)
    }
}

/// Ask the addons for a film's subtitle files. The lookup owns its job, so it keeps running
/// for the player after whoever started it has gone.
pub fn subtitle_lookup(
    services: &Arc<Services>,
    addons: Arc<[Descriptor]>,
    kind: Kind,
    id: String,
) -> SubtitleLookup {
    batches(match &services.addons {
        Some(client) => {
            let chosen = services.network.class(Priority::Selected);
            client.at(chosen).subtitles(&addons, kind, &id)
        }
        None => futures::stream::empty().boxed(),
    })
}

fn batches(mut found: SubtitlesStream) -> SubtitleLookup {
    async move {
        let files = found.next().await?;
        let rest = batches(found);
        Some(SubtitleBatch { files, rest })
    }
    .boxed()
    .shared()
}

impl AppState {
    /// Look up the film's sources and subtitles for a player that is already open. The first
    /// playable source becomes the selection the player starts with; later addon results
    /// still reach it through `streams`.
    pub fn launch(
        &mut self,
        film: FilmDetails,
        video_id: String,
        resume: Option<ResumePoint>,
        pick: Pick,
        cx: &mut Context<Self>,
    ) {
        let Some(services) = self.services.clone() else {
            return;
        };
        // The host's own file has nothing to look up.
        if let Some(selection) = self.shared_selection(&film.id) {
            self.sources.streams = Some((film.id, selection.groups.clone()));
            self.playback.selection = Some(selection);
            self.playback.launch = None;
            self.sources.prefetch.settle(None);
            self.sources.lookups.release();
            cx.notify();
            return;
        }
        // What a party watches opens by the party's rules, whichever way it was asked for.
        let pick = self.guest_pick(&film.id, &video_id).unwrap_or(pick);
        let carried = self.carried_release(&film.id, &video_id);
        let id = film.id.clone();
        let kind = film.kind;
        let kept = film.clone();
        let addons = self.account.installed.clone();
        // The source this video last played from, tried before the ranking's pick.
        let last = services.last_source(&video_id);
        let pick = pick.or_habit(&services, &film.id, &video_id, last.as_ref());
        self.sources.preload = None;
        let subtitles = subtitle_lookup(&services, addons.clone(), film.kind, video_id.clone());
        // Which metadata addon the progress belongs to; ready long before the streams.
        let meta_base = Job(services.runtime.clone().spawn({
            let (services, id) = (services.clone(), id.clone());
            async move { services.metadata_base(kind, &id).await }
        }));
        // A party friend tries the host's own link and their own TorBox before asking every
        // addon, so a whole party never asks the same addon at once.
        let host = match &pick {
            Pick::Party { host, .. } => Some(host.clone()),
            _ => None,
        };
        // Joins the lookup the film page already started for this video.
        let mut receiver = match host {
            Some(_) => None,
            None => {
                let Some(receiver) = self.follow_sources(kind, &video_id, cx) else {
                    return;
                };
                Some(receiver)
            }
        };
        self.embed_sources(film.kind, &film.episodes, cx);
        // Continue Watching can open a show before its details came, or after they failed.
        let listing = (film.episodes.is_empty()
            && matches!(kind, Kind::Series | Kind::Anime)
            && video_id != film.id)
            .then(|| services.details(kind, id.clone()));
        // Another episode's sources are not this one's.
        self.sources.streams = None;
        let start = resume.as_ref().map_or(StartMode::Restart, |point| {
            StartMode::Resume(point.offset_secs)
        });
        let task =
            cx.spawn({
                let id = id.clone();
                let video_id = video_id.clone();
                let services = services.clone();
                async move |state, cx| {
                    let mut meta_base = meta_base;
                    let meta_base = (&mut meta_base.0).await.ok().flatten();
                    let mut film = film;
                    if let Some((job, mut details)) = listing {
                        let mut listed = Box::pin(async move {
                            let _job = job;
                            while let Some(event) = details.next().await {
                                if let ResourceEvent::CacheHit(details)
                                | ResourceEvent::Fresh(details) = event
                                    && !details.episodes.is_empty()
                                {
                                    return Some(details);
                                }
                            }
                            None
                        });
                        let timer = Box::pin(cx.background_executor().timer(EPISODES_WAIT));
                        match futures::future::select(&mut listed, timer).await {
                            futures::future::Either::Left((Some(details), _)) => {
                                film = details;
                                let _ = state.update(cx, |state, cx| {
                                    state.list_episodes(&film, &video_id, cx);
                                });
                            }
                            futures::future::Either::Left((None, _)) => {}
                            // Playing matters more; what comes next is filled in when it arrives.
                            futures::future::Either::Right(_) => {
                                let (state, video_id) = (state.clone(), video_id.clone());
                                cx.spawn(async move |cx| {
                                    if let Some(details) = listed.await {
                                        let _ = state.update(cx, |state, cx| {
                                            state.list_episodes(&details, &video_id, cx);
                                        });
                                    }
                                })
                                .detach();
                            }
                        }
                    }
                    if let Some(host) = &host
                        && let Some(group) = host_source(&state, cx, host, &services).await
                    {
                        let groups = Arc::new(vec![group]);
                        let _ = state.update(cx, |state, cx| {
                            state.sources.streams = Some((id.clone(), groups.clone()));
                            let film = listed(film, state.playback.launch.as_ref(), &video_id);
                            state.playback.selection = Some(PlaybackSelection {
                                film,
                                video_id: video_id.clone(),
                                groups,
                                source: SourceRef::default(),
                                start,
                                meta_base,
                                subtitles: vec![],
                                late_subtitles: Some(subtitles),
                            });
                            cx.notify();
                        });
                        return;
                    }
                    let receiver = match receiver.take() {
                        Some(receiver) => Some(receiver),
                        None => state
                            .update(cx, |state, cx| state.follow_sources(kind, &video_id, cx))
                            .ok()
                            .flatten(),
                    };
                    let Some(mut receiver) = receiver else {
                        return;
                    };
                    let seconds = crate::film_display::seconds(
                        film.runtime.as_deref(),
                        &film.episodes,
                        &video_id,
                    );
                    let mut film = Some(film);
                    let mut latest: Arc<Vec<StreamGroup>> = Arc::default();
                    let mut gave_up = false;
                    let mut wait_until: Option<Instant> = None;
                    // Starts the best there is, or leaves a guest to choose. With nothing to play,
                    // `film` stays for a late answer to start.
                    let settle = |state: &mut AppState,
                                  latest: &mut Arc<Vec<StreamGroup>>,
                                  film: &mut Option<FilmDetails>,
                                  gave_up: bool,
                                  cx: &mut Context<AppState>| {
                        let answered = latest.len();
                        let mut fallback =
                            pick.settle(latest, last.as_ref(), &state.taste(seconds));
                        // None of their own addons has the host's file: the host may lend its link.
                        if fallback.is_none()
                            && let Some(host) = &host
                            && let Some(lent) = state
                                .party
                                .live
                                .as_ref()
                                .and_then(|party| party.host_source()?.lent.clone())
                            && let Some(group) =
                                link_group(host, "Host's link (lent)", LENT_LINK, &lent.url)
                        {
                            Arc::make_mut(latest).push(group);
                            fallback = Some(SourceRef {
                                group: latest.len() - 1,
                                stream: 0,
                            });
                        }
                        if latest.len() != answered {
                            state.sources.streams = Some((id.clone(), latest.clone()));
                        }
                        if film.is_none() {
                            return;
                        }
                        // Nor is there a way to the host's file: go on with the release this person
                        // agreed to for the episode before.
                        if fallback.is_none()
                            && let (Some(host), Some(group)) = (&host, &carried)
                            && let Some(source) =
                                carried_source(host, latest, group, &state.taste(seconds))
                            && let Some(mine) = crate::party::copies::describe(latest, source)
                        {
                            state.party_accept(mine, cx);
                            fallback = Some(source);
                        }
                        cx.notify();
                        let playable = any_playable(latest);
                        if fallback.is_none() && !playable {
                            if let Some(launch) =
                                state.playback.launch.as_mut().filter(|l| l.id == id)
                            {
                                launch.failed = true;
                                launch.problem =
                                    crate::film_display::sources_trouble(latest, gave_up);
                            }
                            return;
                        }
                        let Some(film) = film.take() else {
                            return;
                        };
                        // A late addon answered, or the host lent a link, after nothing had.
                        if let Some(launch) = state.playback.launch.as_mut().filter(|l| l.id == id)
                        {
                            launch.failed = false;
                            launch.problem = None;
                        }
                        let selection = PlaybackSelection {
                            film: listed(film, state.playback.launch.as_ref(), &video_id),
                            video_id: video_id.clone(),
                            groups: latest.clone(),
                            source: fallback.unwrap_or_default(),
                            start,
                            meta_base: meta_base.clone(),
                            subtitles: vec![],
                            late_subtitles: Some(subtitles.clone()),
                        };
                        if fallback.is_some() {
                            state.playback.selection = Some(selection);
                        } else if let Some(launch) =
                            state.playback.launch.as_mut().filter(|l| l.id == id)
                        {
                            launch.choice = Some(Box::new(selection));
                        }
                    };
                    loop {
                        let event = match wait_until.filter(|_| film.is_some()) {
                            Some(until) => {
                                let next = Box::pin(receiver.next());
                                let timer = Box::pin(
                                    cx.background_executor()
                                        .timer(until.saturating_duration_since(Instant::now())),
                                );
                                match futures::future::select(next, timer).await {
                                    futures::future::Either::Left((event, _)) => event,
                                    futures::future::Either::Right(_) => {
                                        wait_until = None;
                                        let picked = state.update(cx, |state, cx| {
                                            let taste = state.taste(seconds);
                                            let Some(source) =
                                                pick.after_wait(&latest, last.as_ref(), &taste)
                                            else {
                                                return;
                                            };
                                            let Some(film) = film.take() else {
                                                return;
                                            };
                                            state.playback.selection = Some(PlaybackSelection {
                                                film: listed(
                                                    film,
                                                    state.playback.launch.as_ref(),
                                                    &video_id,
                                                ),
                                                video_id: video_id.clone(),
                                                groups: latest.clone(),
                                                source,
                                                start,
                                                meta_base: meta_base.clone(),
                                                subtitles: vec![],
                                                late_subtitles: Some(subtitles.clone()),
                                            });
                                            cx.notify();
                                        });
                                        if picked.is_err() {
                                            return;
                                        }
                                        continue;
                                    }
                                }
                            }
                            None => receiver.next().await,
                        };
                        let Some(event) = event else {
                            break;
                        };
                        let (groups, slow) = match event {
                            StreamsEvent::Groups(groups) => (groups, false),
                            StreamsEvent::Slow(groups) => (groups, true),
                            StreamsEvent::Failed(_) => {
                                gave_up = true;
                                continue;
                            }
                            StreamsEvent::NoSources => continue,
                        };
                        let picked = state.update(cx, |state, cx| {
                            state.sources.streams = Some((id.clone(), groups.clone()));
                            // Holding out for the release in progress, or for the source this video
                            // last played from; without either, the best so far starts at once.
                            let source = pick.early(&groups, last.as_ref(), &state.taste(seconds));
                            latest = groups.clone();
                            let taste = state.taste(seconds);
                            if let Some(launch) =
                                state.playback.launch.as_mut().filter(|l| l.id == id)
                                && let Some(found) =
                                    launch.hear(&pick, &groups, last.as_ref(), &taste)
                            {
                                state.playback.selection = Some(found);
                            }
                            // Something else is playable: give the held-out source a little longer.
                            if source.is_none()
                                && wait_until.is_none()
                                && let Some(patience) = pick.holds_out()
                                && any_playable(&groups)
                            {
                                wait_until = Some(Instant::now() + patience);
                            }
                            if let Some(source) = source
                                && let Some(film) = film.take()
                            {
                                state.playback.selection = Some(PlaybackSelection {
                                    film: listed(film, state.playback.launch.as_ref(), &video_id),
                                    video_id: video_id.clone(),
                                    groups,
                                    source,
                                    start,
                                    meta_base: meta_base.clone(),
                                    subtitles: vec![],
                                    late_subtitles: Some(subtitles.clone()),
                                });
                            }
                            cx.notify();
                            let waiting = film.is_some();
                            // The addons left to answer are late. Whatever can play has waited
                            // enough; with nothing, say so and start a late answer if one comes.
                            let lent = (state.party.live.as_ref()).is_some_and(|party| {
                                party
                                    .host_source()
                                    .is_some_and(|source| source.lent.is_some())
                            });
                            let settles = any_playable(&latest) || host.is_some() && lent;
                            if let Some(launch) =
                                state.playback.launch.as_mut().filter(|l| l.id == id)
                            {
                                launch.failed = waiting && slow && !settles;
                                launch.problem = (launch.failed)
                                    .then(|| crate::film_display::sources_trouble(&latest, gave_up))
                                    .flatten();
                            }
                            // The late ones are still heard: their sources join the player's.
                            if waiting && slow && settles {
                                settle(state, &mut latest, &mut film, gave_up, cx);
                            }
                        });
                        if picked.is_err() {
                            return;
                        }
                    }
                    let _ = state.update(cx, |state, cx| {
                        settle(state, &mut latest, &mut film, gave_up, cx)
                    });
                }
            });
        self.playback.selection = None;
        let replaced = self.playback.launch.replace(Launch {
            id,
            video_id,
            film: kept,
            resume,
            failed: false,
            problem: None,
            choice: None,
            _task: task,
        });
        // A lookup only the replaced play waited on stops, and so does what a hover started.
        drop(replaced);
        self.sources.prefetch.settle(None);
        self.sources.lookups.release();
        cx.notify();
    }

    /// Gives a show that opened without its episode list the one `details` has.
    fn list_episodes(&mut self, details: &FilmDetails, video_id: &str, cx: &mut Context<Self>) {
        self.embed_sources(details.kind, &details.episodes, cx);
        let playing = self
            .playback
            .selection
            .as_mut()
            .filter(|playing| playing.video_id == video_id)
            .map(|playing| &mut playing.film);
        let choosing = (self.playback.launch.as_mut())
            .filter(|launch| launch.video_id == video_id)
            .and_then(|launch| launch.choice.as_mut());
        if let Some(choice) = choosing
            && choice.film.id == details.id
            && choice.film.episodes.is_empty()
        {
            choice.film.episodes.clone_from(&details.episodes);
        }
        let opened = (self.playback.launch.as_mut())
            .filter(|launch| launch.video_id == video_id)
            .map(|launch| &mut launch.film);
        for film in opened.into_iter().chain(playing) {
            if film.id == details.id && film.episodes.is_empty() {
                film.episodes.clone_from(&details.episodes);
            }
        }
        cx.notify();
    }
}

/// The best stream of the release `group` that does not contradict the host's.
fn carried_source(
    host: &PartyRelease,
    groups: &[StreamGroup],
    group: &str,
    taste: &Taste,
) -> Option<SourceRef> {
    binge_sources(groups, group, taste).find(|source| {
        crate::party::copies::describe(groups, *source)
            .is_some_and(|mine| !mine.against(&host.into()).blocked())
    })
}

/// `film` with the episodes that arrived after the play stopped waiting for them.
fn listed(mut film: FilmDetails, launch: Option<&Launch>, video_id: &str) -> FilmDetails {
    if film.episodes.is_empty()
        && let Some(launch) = launch
        && launch.video_id == video_id
        && launch.film.id == film.id
    {
        film.episodes.clone_from(&launch.film.episodes);
    }
    film
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> PartyRelease {
        PartyRelease {
            addon: "com.aiostreams.viren070".into(),
            torrent: None,
            label: "[TB+] 4K\nThe.Film.2160p.mkv\n12.4 GB".into(),
            binge_group: Some("aio|2160p".into()),
            file_name: Some("The.Film.2160p.mkv".into()),
            file_size: Some(13_314_398_618),
            cached: None,
        }
    }

    fn source(group: &StreamGroup) -> &StreamSource {
        match &group.state {
            StreamState::Ready(streams) => &streams[0],
            _ => panic!("a source"),
        }
    }

    #[test]
    fn the_hosts_link_counts_as_the_hosts_own_file() {
        let url =
            url::Url::parse("https://aio.example/api/v1/debrid/playback/a/-/f/tt1/x").unwrap();
        let group = link_group(&host(), "Host's link", PARTY_LINK, &url).expect("a group");
        let mine = ReleaseMetadata::of(&group, source(&group));
        let theirs = ReleaseMetadata::from(&host());
        assert!(mine.against(&theirs).is_same_release());
        assert_eq!(
            panorama_core::party::find_exact(&host(), std::slice::from_ref(&group)),
            Some((0, 0))
        );
    }

    #[test]
    fn a_subtitle_lookup_gives_each_batch_to_the_film_page_and_the_player() {
        let batch = |name: &str| {
            let url = format!("https://subs.example/{name}.srt");
            vec![panorama_core::addons::SubtitleSource {
                url: url::Url::parse(&url).unwrap(),
                lang: "eng".into(),
                addon: name.into(),
            }]
        };
        let page = batches(futures::stream::iter(["a", "b"].map(batch)).boxed());
        let mut player = page.clone();
        let first = page.now_or_never().flatten().expect("a batch");
        assert_eq!(first.files, batch("a"));
        // The player takes over from what the page already has, or starts from the beginning.
        let rest = first.rest.now_or_never().flatten().expect("a batch");
        assert_eq!(rest.files, batch("b"));
        let mut found = vec![];
        while let Some(batch) = player.now_or_never().flatten() {
            found.extend(batch.files);
            player = batch.rest;
        }
        assert_eq!(found, ["a", "b"].map(batch).concat());
    }

    /// What keeps these links out of the store goes by the addon key.
    #[test]
    fn every_group_built_for_a_party_is_known_as_one() {
        let url = url::Url::parse("https://cdn.example/film.mkv").unwrap();
        let release = PartyRelease {
            torrent: Some(panorama_core::party::TorrentRef {
                info_hash: "0123456789abcdef0123456789abcdef01234567".into(),
                file_idx: None,
            }),
            ..host()
        };
        let groups = [
            host_copy(&release),
            link_group(&release, "Host's link", PARTY_LINK, &url),
            link_group(&release, "Host's link (lent)", LENT_LINK, &url),
            torbox_group("The.Film.2160p.mkv", 1, &url),
        ];
        for group in groups {
            let addon = group.expect("a group").addon;
            assert!(crate::party::copies::is_party_only(addon.as_str()));
        }
        for own in ["com.aiostreams.viren070#5f3a", "panorama.magnet#link"] {
            assert!(!crate::party::copies::is_party_only(own));
        }
    }

    /// An addon group holding one file, at `url` so a renewed answer differs from the last.
    fn offers(addon: &str, file: &str, size: u64, url: &str) -> StreamGroup {
        let stream = serde_json::json!({
            "url": url,
            "behaviorHints": { "filename": file, "videoSize": size },
        });
        StreamGroup {
            addon: serde_json::from_value(addon.into()).unwrap(),
            name: addon.into(),
            embedded: false,
            state: StreamState::Ready(vec![StreamSource {
                stream: serde_json::from_value(stream).unwrap(),
                name: Some(addon.into()),
                title: Some(file.into()),
                description: None,
            }]),
        }
    }

    #[test]
    fn the_hosts_file_from_a_late_addon_ends_a_guests_wait_to_choose() {
        let host = host();
        let pick = Pick::Party {
            host: host.clone(),
            accepted: None,
        };
        let taste = Taste::default();
        let other = offers("other#1", "Film.720p.mkv", 1, "https://a.invalid/1");
        // Every addon left is late, and none that answered has the host's file.
        let mut slow = Arc::new(vec![other.clone()]);
        assert_eq!(pick.settle(&mut slow, None, &taste), None);
        let mut launch = Launch::preview_choice(PlaybackSelection {
            film: crate::fixtures::details("tmdb:100").unwrap(),
            video_id: "tmdb:100".into(),
            groups: slow,
            source: SourceRef::default(),
            start: StartMode::Restart,
            meta_base: None,
            subtitles: vec![],
            late_subtitles: None,
        });
        // A late answer without it only adds to the choice.
        let third = offers("third#1", "Film.480p.mkv", 2, "https://c.invalid/1");
        let more = Arc::new(vec![third.clone(), other.clone()]);
        assert!(launch.hear(&pick, &more, None, &taste).is_none());
        let choice = launch.choice.as_ref().expect("still theirs to choose");
        assert_eq!(*choice.groups, [other.clone(), third.clone()]);
        // One with it plays at once, wherever its addon stands in the account.
        let exact = offers(
            "late#1",
            host.file_name.as_deref().unwrap(),
            host.file_size.unwrap(),
            "https://b.invalid/1",
        );
        let all = Arc::new(vec![exact.clone(), third, other.clone()]);
        let found = launch.hear(&pick, &all, None, &taste).expect("a match");
        assert_eq!(found.selected(), Some(source(&exact)));
        assert!(launch.choice.is_none());
        // Once it plays, a later answer doesn't start it again.
        assert!(launch.hear(&pick, &all, None, &taste).is_none());

        // When an accepted copy is absent, the host's exact file arriving late still resolves it.
        let missing = offers("missing#1", "Gone.1080p.mkv", 999, "https://gone.invalid/1");
        let accepted = Box::new(ReleaseMetadata::of(&missing, source(&missing)));
        let pick_with_accepted = Pick::Party {
            host: host.clone(),
            accepted: Some(accepted),
        };
        let mut choice = Launch::preview_choice(PlaybackSelection {
            film: crate::fixtures::details("tmdb:100").unwrap(),
            video_id: "tmdb:100".into(),
            groups: Arc::new(vec![other.clone()]),
            source: SourceRef::default(),
            start: StartMode::Restart,
            meta_base: None,
            subtitles: vec![],
            late_subtitles: None,
        });
        let found = choice
            .hear(&pick_with_accepted, &all, None, &taste)
            .expect("host exact file resolves pending choice");
        assert_eq!(found.selected(), Some(source(&exact)));
    }

    #[test]
    fn the_next_episode_goes_on_with_the_release_a_guest_agreed_to() {
        let mut host = host();
        host.file_name = Some("Show.S01E02.2160p.mkv".into());
        let offer = |file: &str, group: &str| {
            let mut offer = offers("mine#1", file, 5, "https://a.invalid/1");
            let StreamState::Ready(streams) = &mut offer.state else {
                unreachable!()
            };
            streams[0].stream.behavior_hints.binge_group = Some(group.into());
            offer
        };
        let taste = Taste::default();
        let found = |offer: StreamGroup| carried_source(&host, &[offer], "mine|1080p", &taste);
        let same = offer("Show.S01E02.1080p.mkv", "mine|1080p");
        assert_eq!(found(same), Some(SourceRef::default()));
        assert_eq!(found(offer("Show.S01E02.720p.mkv", "mine|720p")), None);
    }

    #[test]
    fn a_file_on_your_own_torbox_matches_by_name_and_size() {
        let url = url::Url::parse("https://api.torbox.app/v1/api/torrents/requestdl").unwrap();
        let group = torbox_group("The.Film.2160p.mkv", 13_314_398_618, &url).expect("a group");
        let mine = ReleaseMetadata::of(&group, source(&group));
        assert!(
            mine.against(&ReleaseMetadata::from(&host()))
                .is_same_release()
        );
    }

    #[test]
    fn a_play_that_stopped_waiting_still_gets_the_episodes_that_arrived() {
        let show = crate::fixtures::details("tmdb:200").unwrap();
        let video_id = show.episodes[0].id.clone();
        let mut opened = show.clone();
        opened.episodes = vec![];
        let launch = Launch {
            id: show.id.clone(),
            video_id: video_id.clone(),
            film: show.clone(),
            resume: None,
            failed: false,
            problem: None,
            choice: None,
            _task: Task::ready(()),
        };
        let found = listed(opened.clone(), Some(&launch), &video_id);
        assert_eq!(found.episodes, show.episodes);
        // Another episode's launch says nothing about this one.
        assert!(listed(opened, Some(&launch), "other").episodes.is_empty());
    }

    #[test]
    fn a_carried_release_skips_its_files_of_other_episodes() {
        let host = PartyRelease {
            file_name: Some("Show.S01E02.1080p.mkv".into()),
            label: "Show.S01E02.1080p.mkv".into(),
            file_size: None,
            ..host()
        };
        let stream = |file: &str| {
            let stream = serde_json::json!({
                "url": format!("https://a.invalid/{file}"),
                "behaviorHints": { "filename": file, "bingeGroup": "mine" },
            });
            StreamSource {
                stream: serde_json::from_value(stream).unwrap(),
                name: None,
                title: Some(file.into()),
                description: None,
            }
        };
        let groups = [StreamGroup {
            addon: serde_json::from_value("own#1".into()).unwrap(),
            name: "own".into(),
            embedded: false,
            state: StreamState::Ready(vec![
                stream("Show.S01E01.1080p.mkv"),
                stream("Show.S01E02.1080p.mkv"),
            ]),
        }];
        let taste = Taste::default();
        let first = binge_sources(&groups, "mine", &taste).next();
        assert_eq!(first.map(|source| source.stream), Some(0));
        let carried = carried_source(&host, &groups, "mine", &taste);
        assert_eq!(carried.map(|source| source.stream), Some(1));
    }
}
