//! Watch progress, resume points and the watchlist, driven through the core.
//!
//! Progress goes through the core's `Player` model. The core owns
//! library-item creation, the watched threshold, local persistence through the
//! Env storage and the network sync. Like the TS runtime, every progress call is
//! a no-op while signed out: nothing is recorded locally or remotely, and
//! `resume` reports nothing. All calls only dispatch core actions; none block.

use std::{collections::HashSet, sync::MutexGuard};

use serde_json::json;
use stremio_core::{
    models::player::Selected,
    runtime::msg::{Action, ActionCtx, ActionLoad, ActionPlayer},
    types::{
        addon::{ResourcePath, ResourceRequest},
        library::LibraryItemState,
        resource::{MetaItemPreview, Stream, Video},
        watched_bitfield::{WatchedBitField, WatchedField},
    },
};
use url::Url;

use super::{CoreError, CoreErrorKind, CoreSession, model::CoreModelField, session::Running};
use crate::addons::{Episode, Kind};

/// Playback time between pushes to the core (`PROGRESS_SYNC_INTERVAL_SECONDS`).
const SYNC_INTERVAL_SECS: f64 = 10.0;
/// `normalizeResumeState`: offset at least this far in...
const RESUME_MIN_OFFSET_SECS: f64 = 30.0;
/// ...and at least this much left.
const RESUME_MIN_REMAINING_SECS: f64 = 60.0;
const DEVICE: &str = "Panorama";

/// Where a film can be resumed from; only produced when it is worth resuming.
#[derive(Clone, Debug, PartialEq)]
pub struct ResumePoint {
    /// Saved position in seconds.
    pub offset_secs: f64,
    /// Saved duration in seconds.
    pub duration_secs: f64,
    /// The video last played: an episode's `Video.id`, or the film's own id for a movie.
    pub video_id: Option<String>,
}

impl ResumePoint {
    /// The share already played, 0 while the duration is unknown.
    pub fn progress(&self) -> f32 {
        if self.duration_secs > 0.0 {
            (self.offset_secs / self.duration_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        }
    }
}

/// What the account last left at an episode; see [`EpisodePointer`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Standing {
    /// Stopped part way, at a position worth resuming.
    InProgress,
    /// Up next: the one before it was finished, or it was barely opened.
    Next,
    /// Stopped in its last minute, so the one after it is next.
    Ended,
    /// At its very start with nothing pending: a show's last episode once finished, or a title
    /// taken out of Continue Watching.
    Cleared,
}

/// The episode a show's progress points at, whatever the position in it. [`ResumePoint`] covers
/// only positions worth resuming, which a show between two episodes does not have.
#[derive(Clone, Debug, PartialEq)]
pub struct EpisodePointer {
    /// The episode's `Video.id`.
    pub video_id: String,
    /// What was left there.
    pub standing: Standing,
}

/// One position report from the video player.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlaybackSample {
    /// Current position in seconds.
    pub time_secs: f64,
    /// Total duration in seconds; reports with no duration yet are not pushed.
    pub duration_secs: f64,
    /// Whether playback is paused.
    pub paused: bool,
}

/// The film fields the watchlist and library item are created from.
#[derive(Clone, Debug, PartialEq)]
pub struct FilmMeta {
    /// Opaque film ID, as used by the addons.
    pub id: String,
    /// The type the library item is stored under.
    pub kind: Kind,
    /// Display name.
    pub name: String,
    /// Poster image, if known.
    pub poster: Option<Url>,
}

impl FilmMeta {
    pub(super) fn preview(&self) -> Result<MetaItemPreview, CoreError> {
        serde_json::from_value(json!({
            "id": self.id, "type": self.kind.stremio(), "name": self.name, "poster": self.poster,
        }))
        .map_err(|_| CoreErrorKind::Other.into())
    }
}

/// A film and the core stream about to be played.
#[derive(Clone, Debug)]
pub struct PlaybackTarget {
    /// The film being played.
    pub film: FilmMeta,
    /// What the stream request plays: the episode's `Video.id`, or the film id for a movie.
    pub video_id: String,
    /// The chosen stream, as supplied by the addons module.
    pub stream: Stream,
    /// Addon that supplies the film's metadata; the core loads it to create the library item.
    pub meta_base: Url,
    /// Addon that supplied the stream.
    pub stream_base: Url,
}

/// Per-playback throttle state; reset whenever a playback begins or stops.
#[derive(Default)]
pub(super) struct Tracker {
    film: Option<String>,
    last_sync: f64,
    paused: Option<bool>,
    last: Option<PlaybackSample>,
}

pub(super) fn resume_point(state: &LibraryItemState) -> Option<ResumePoint> {
    let (offset_secs, duration_secs) = (
        state.time_offset as f64 / 1000.0,
        state.duration as f64 / 1000.0,
    );
    (offset_secs >= RESUME_MIN_OFFSET_SECS
        && duration_secs - offset_secs >= RESUME_MIN_REMAINING_SECS)
        .then(|| ResumePoint {
            offset_secs,
            duration_secs,
            video_id: state.video_id.clone(),
        })
}

pub(super) fn pointer(state: &LibraryItemState) -> Option<EpisodePointer> {
    let video_id = state.video_id.clone()?;
    let secs = |millis: u64| millis as f64 / 1000.0;
    let (offset, left) = (
        secs(state.time_offset),
        secs(state.duration.saturating_sub(state.time_offset)),
    );
    let standing = if state.time_offset == 0 {
        Standing::Cleared
    } else if resume_point(state).is_some() {
        Standing::InProgress
    } else if state.duration > 0
        && offset >= RESUME_MIN_OFFSET_SECS
        && left < RESUME_MIN_REMAINING_SECS
    {
        Standing::Ended
    } else {
        Standing::Next
    };
    Some(EpisodePointer { video_id, standing })
}

/// What [`core_order`] and [`watched_field`] read of a video.
fn listed(video: &Video) -> Episode {
    let series = video.series_info.as_ref();
    Episode {
        id: video.id.clone(),
        season: series.map_or(0, |info| info.season),
        number: series.map_or(0, |info| info.episode),
        numbered: series.is_some(),
        title: String::new(),
        overview: None,
        thumbnail: None,
        released: (video.released).map(|at| at.to_rfc3339()),
        runtime: None,
        streams: None,
    }
}

/// `episodes` as the core's bitfield is laid out: sorted by season, episode, then release date.
pub(super) fn core_order(episodes: &[Episode]) -> Vec<&Episode> {
    let mut ordered: Vec<_> = episodes.iter().collect();
    // The core's order: this must line up with the bits it wrote.
    ordered.sort_by_key(|episode| {
        (
            episode.numbered,
            episode.season,
            episode.number,
            &episode.released,
        )
    });
    ordered
}

/// The watched bits over `ordered`, all clear when nothing was marked yet. `None` when the
/// stored bits cannot be read or placed, which must not be mistaken for none set.
pub(super) fn watched_field(
    state: &LibraryItemState,
    ordered: &[&Episode],
) -> Option<WatchedBitField> {
    let ids: Vec<String> = ordered.iter().map(|episode| episode.id.clone()).collect();
    match &state.watched {
        Some(watched) if loses_history(watched, &ids) => None,
        Some(watched) => WatchedBitField::construct_with_videos(watched.clone(), ids).ok(),
        None => Some(WatchedBitField::construct_from_array(
            vec![false; ids.len()],
            ids,
        )),
    }
}

/// Whether `watched` has bits set but `ids` lacks the episode they are placed by. The core reads
/// that as all clear, and writing it back would wipe the account's history.
fn loses_history(watched: &WatchedField, ids: &[String]) -> bool {
    /// Far past any show's length.
    const LONGEST: usize = 100_000;
    // `{anchor}:{length}:{bits}`, where only the anchor may hold a colon.
    let serialized = watched.to_string();
    let mut parts = serialized.rsplitn(3, ':').skip(1);
    let (Some(length), Some(anchor)) = (parts.next(), parts.next()) else {
        return true;
    };
    if ids.iter().any(|id| id == anchor) {
        return false;
    }
    let Some(length) = length
        .parse::<usize>()
        .ok()
        .filter(|length| (1..=LONGEST).contains(length))
    else {
        return true;
    };
    // Read against a list that has the anchor where the field says it is.
    let mut placed = vec![String::new(); length];
    placed[length - 1] = anchor.to_owned();
    WatchedBitField::construct_with_videos(watched.clone(), placed)
        .map_or(true, |field| (0..length).any(|index| field.get(index)))
}

/// The ids in `episodes` marked watched.
fn watched_ids(state: &LibraryItemState, episodes: &[Episode]) -> HashSet<String> {
    let ordered = core_order(episodes);
    let Some(field) = watched_field(state, &ordered) else {
        return HashSet::new();
    };
    // The field is laid out over `ordered`. An id listed twice is read at its first place, the
    // only one the core marks.
    let mut seen = HashSet::new();
    ordered
        .into_iter()
        .enumerate()
        .filter(|(index, episode)| seen.insert(&episode.id) && field.get(*index))
        .map(|(_, episode)| episode.id.clone())
        .collect()
}

fn millis(secs: f64) -> u64 {
    (secs * 1000.0).round().max(0.0) as u64
}

impl Running {
    fn tracker(&self) -> MutexGuard<'_, Tracker> {
        self.tracker.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn player(&self, action: ActionPlayer) {
        self.dispatch_to(Some(CoreModelField::Player), Action::Player(action));
    }

    /// The episode the core's player has loaded, once its show's metadata arrived.
    fn playing_episode(&self) -> Option<Video> {
        let model = self.runtime.model().unwrap_or_else(|p| p.into_inner());
        let player = &model.player;
        let id = &player.selected.as_ref()?.stream_request.as_ref()?.path.id;
        let meta = player.meta_item.as_ref()?.content.as_ref()?.ready()?;
        meta.videos.iter().find(|video| video.id == *id).cloned()
    }

    /// Whether marking the playing show keeps what is already marked: false when the stored
    /// bits are placed by an episode the loaded metadata lacks, which the core reads as none.
    fn watched_readable(&self) -> bool {
        let model = self.runtime.model().unwrap_or_else(|p| p.into_inner());
        let player = &model.player;
        let meta = player.meta_item.as_ref();
        let meta = meta.and_then(|meta| meta.content.as_ref()?.ready());
        let (Some(item), Some(meta)) = (&player.library_item, meta) else {
            return false;
        };
        let episodes: Vec<Episode> = meta.videos.iter().map(listed).collect();
        watched_field(&item.state, &core_order(&episodes)).is_some()
    }

    fn time_action(&self, seek: bool, time_secs: f64, duration_secs: f64) {
        let (time, duration, device) = (millis(time_secs), millis(duration_secs), DEVICE.into());
        self.player(if seek {
            ActionPlayer::Seek {
                time,
                duration,
                device,
            }
        } else {
            ActionPlayer::TimeChanged {
                time,
                duration,
                device,
            }
        });
    }

    /// `flushPlaybackProgress`: only with a finite positive duration.
    fn flush(&self, tracker: &mut Tracker, sample: PlaybackSample) {
        if sample.time_secs.is_finite()
            && sample.duration_secs.is_finite()
            && sample.duration_secs > 0.0
        {
            self.time_action(false, sample.time_secs, sample.duration_secs);
            tracker.last_sync = sample.time_secs;
        }
    }
}

impl CoreSession {
    pub(super) fn signed_in_running(&self) -> Result<&Running, CoreError> {
        match self.running() {
            Some(running) if self.is_signed_in() => Ok(running),
            _ => Err(CoreErrorKind::NotSignedIn.into()),
        }
    }

    /// Returns the saved resume point when the position is at least 30 s in with
    /// at least 60 s left (`normalizeResumeState`); `None` while signed out.
    pub fn resume(&self, film_id: &str) -> Option<ResumePoint> {
        let running = self.running().filter(|_| self.is_signed_in())?;
        let model = running.runtime.model().unwrap_or_else(|p| p.into_inner());
        resume_point(&model.ctx.inner.library.items.get(film_id)?.state)
    }

    /// The episode a show's progress points at; `None` while signed out, or for a title never
    /// played.
    pub fn episode_pointer(&self, film_id: &str) -> Option<EpisodePointer> {
        let running = self.running().filter(|_| self.is_signed_in())?;
        let model = running.runtime.model().unwrap_or_else(|p| p.into_inner());
        pointer(&model.ctx.inner.library.items.get(film_id)?.state)
    }

    /// The episode ids of the title already watched; empty while signed out or for a
    /// title the account has no progress on.
    pub fn watched_episodes(&self, film_id: &str, episodes: &[Episode]) -> HashSet<String> {
        let Some(running) = self.running().filter(|_| self.is_signed_in()) else {
            return HashSet::new();
        };
        let model = running.runtime.model().unwrap_or_else(|p| p.into_inner());
        model
            .ctx
            .inner
            .library
            .items
            .get(film_id)
            .map(|item| watched_ids(&item.state, episodes))
            .unwrap_or_default()
    }

    /// Whether the film is saved to the watchlist (neither removed nor temporary).
    /// `false` while signed out.
    pub fn in_library(&self, film_id: &str) -> bool {
        let Some(running) = self.running().filter(|_| self.is_signed_in()) else {
            return false;
        };
        let model = running.runtime.model().unwrap_or_else(|p| p.into_inner());
        model
            .ctx
            .inner
            .library
            .items
            .get(film_id)
            .is_some_and(|item| !item.removed && !item.temp)
    }

    /// Adds or removes the film from the watchlist (`setWatchlisted`). The change
    /// lands asynchronously; observe `CoreChange::LibraryChanged`.
    pub fn set_in_library(&self, film: &FilmMeta, saved: bool) -> Result<(), CoreError> {
        let running = self.signed_in_running()?;
        running.dispatch_to(
            None,
            Action::Ctx(if saved {
                ActionCtx::AddToLibrary(film.preview()?)
            } else {
                ActionCtx::RemoveFromLibrary(film.id.clone())
            }),
        );
        Ok(())
    }

    /// Loads the film into the core's player so progress can be reported
    /// (`beginPlayback`). `start_secs` is where playback starts (a resume offset or 0).
    pub fn begin_playback(&self, target: PlaybackTarget, start_secs: f64) -> Result<(), CoreError> {
        let running = self.signed_in_running()?;
        let id = &target.film.id;
        let kind = target.film.kind.stremio();
        let request = |base: &Url, resource, id: &str| {
            ResourceRequest::new(
                base.clone(),
                ResourcePath::without_extra(resource, kind, id),
            )
        };
        let selected = Selected {
            stream: target.stream.clone(),
            stream_request: Some(request(&target.stream_base, "stream", &target.video_id)),
            meta_request: Some(request(&target.meta_base, "meta", id)),
            subtitles_path: None,
        };
        let mut tracker = running.tracker();
        *tracker = Tracker {
            film: Some(id.clone()),
            last_sync: if start_secs.is_finite() {
                start_secs.max(0.0)
            } else {
                0.0
            },
            ..Tracker::default()
        };
        running.dispatch_to(
            Some(CoreModelField::Player),
            Action::Load(ActionLoad::Player(Box::new(selected))),
        );
        Ok(())
    }

    /// Reports the playback position. Pushes to the core when the pause state
    /// changes, or the position moved 10 s or more since the last push.
    pub fn report_progress(&self, film_id: &str, sample: PlaybackSample) {
        let Ok(running) = self.signed_in_running() else {
            return;
        };
        let mut tracker = running.tracker();
        if tracker.film.as_deref() != Some(film_id) {
            return;
        }
        tracker.last = Some(sample);
        let previous = tracker.paused.replace(sample.paused);
        let mut flushed = false;
        if previous != Some(sample.paused) {
            running.player(ActionPlayer::PausedChanged {
                paused: sample.paused,
            });
            // The first sample only announces the state; later changes are pauses/resumes.
            if previous.is_some() {
                running.flush(&mut tracker, sample);
                flushed = true;
            }
        }
        if !flushed && (sample.time_secs - tracker.last_sync).abs() >= SYNC_INTERVAL_SECS {
            running.flush(&mut tracker, sample);
        }
    }

    /// Reports a user seek (`seekPlayback`): the core records the new position
    /// at once and the 10 s window restarts from it.
    pub fn report_seek(&self, film_id: &str, sample: PlaybackSample) {
        let Ok(running) = self.signed_in_running() else {
            return;
        };
        let mut tracker = running.tracker();
        if tracker.film.as_deref() != Some(film_id) || !sample.time_secs.is_finite() {
            return;
        }
        let time = sample.time_secs.max(0.0);
        tracker.last = Some(PlaybackSample {
            time_secs: time,
            ..sample
        });
        running.time_action(true, time, sample.duration_secs.max(0.0));
        tracker.last_sync = time;
    }

    /// The video reached its end: pushes the final position at the duration so
    /// the core's watched threshold marks the film watched, then sends `Ended`
    /// (the TS runtime's `ended` handler). An episode is marked watched outright, since the
    /// threshold counts time played and one with its recap and credits skipped falls short.
    /// Call `stop_playback` afterwards.
    pub fn finish(&self, film_id: &str) {
        let Ok(running) = self.signed_in_running() else {
            return;
        };
        let mut tracker = running.tracker();
        let Some(mut last) = tracker
            .last
            .filter(|_| tracker.film.as_deref() == Some(film_id))
        else {
            return;
        };
        last.time_secs = last.duration_secs;
        running.flush(&mut tracker, last);
        tracker.last = Some(last);
        if let Some(video) = running.playing_episode()
            && running.watched_readable()
        {
            running.player(ActionPlayer::MarkVideoAsWatched(video, true));
        }
        running.player(ActionPlayer::Ended);
    }

    /// Stops playback (`stopPlayback`): flushes the last position, then unloads
    /// the player, which makes the core push the library item.
    pub fn stop_playback(&self, film_id: &str) {
        let Ok(running) = self.signed_in_running() else {
            return;
        };
        let mut tracker = running.tracker();
        if tracker.film.as_deref() != Some(film_id) {
            return;
        }
        if let Some(last) = tracker.last {
            running.flush(&mut tracker, last);
        }
        *tracker = Tracker::default();
        running.dispatch_to(Some(CoreModelField::Player), Action::Unload);
    }
}

#[cfg(test)]
mod watched_tests {
    use super::*;
    use proptest::prelude::*;
    use std::time::Instant;

    fn video(id: &str, number: u32, numbered: bool) -> Episode {
        Episode {
            id: id.into(),
            season: 1,
            number,
            numbered,
            title: id.into(),
            overview: None,
            thumbnail: None,
            released: None,
            runtime: None,
            streams: None,
        }
    }

    #[test]
    fn bits_placed_by_an_episode_the_list_lacks_are_not_read_as_clear() {
        let stored = |bits: Vec<bool>| {
            let ids = ["s:1:1", "s:1:2", "s:1:3"].map(String::from).to_vec();
            LibraryItemState {
                watched: Some(WatchedBitField::construct_from_array(bits, ids).into()),
                ..Default::default()
            }
        };
        let listed = [video("s:1:1", 1, true), video("s:1:3", 3, true)];
        let ordered = core_order(&listed);
        // Anchored on the second episode, which the list no longer has.
        let watched = stored(vec![true, true, false]);
        assert!(watched_field(&watched, &ordered).is_none());
        // Nothing set, so nothing to lose.
        assert!(watched_field(&stored(vec![false; 3]), &ordered).is_some());
        let anchored = stored(vec![true, false, true]);
        assert!(watched_field(&anchored, &ordered).is_some());
    }

    #[test]
    fn an_unnumbered_video_keeps_its_place_in_the_core_bitfield() {
        let core_order = ["bonus", "e1", "e2"].map(String::from).to_vec();
        let field = WatchedBitField::construct_from_array(vec![true, false, true], core_order);
        let state = LibraryItemState {
            watched: Some(field.into()),
            ..Default::default()
        };
        let episodes = [
            video("e1", 1, true),
            video("e2", 2, true),
            video("bonus", 3, false),
        ];
        let watched = watched_ids(&state, &episodes);
        assert_eq!(
            watched,
            HashSet::from(["bonus".to_owned(), "e2".to_owned()])
        );
    }

    #[test]
    fn an_id_listed_twice_is_read_at_its_first_place() {
        let read = |bits: [bool; 3]| {
            let ids = ["e1", "e1", "e2"].map(String::from).to_vec();
            let field = WatchedBitField::construct_from_array(bits.to_vec(), ids);
            let state = LibraryItemState {
                watched: Some(field.into()),
                ..Default::default()
            };
            let episodes = [
                video("e1", 1, true),
                video("e1", 2, true),
                video("e2", 3, true),
            ];
            watched_ids(&state, &episodes)
        };
        assert_eq!(read([false, true, true]), HashSet::from(["e2".to_owned()]));
        assert_eq!(read([true, false, false]), HashSet::from(["e1".to_owned()]));
    }

    /// Guards each episode's bit being looked up by a search through the whole show.
    #[test]
    fn a_long_show_is_read_in_about_the_time_it_takes_to_lay_out() {
        let episodes: Vec<_> = (1..=10_000)
            .map(|number| video(&format!("tt0386676:1:{number}"), number, true))
            .collect();
        let ids = episodes.iter().map(|episode| episode.id.clone()).collect();
        let field = WatchedBitField::construct_from_array(vec![true; episodes.len()], ids);
        let state = LibraryItemState {
            watched: Some(field.into()),
            ..Default::default()
        };
        let quickest = |work: &dyn Fn() -> bool| {
            let timed = (0..5).map(|_| {
                let started = Instant::now();
                assert!(work());
                started.elapsed()
            });
            timed.min().unwrap()
        };
        let lay_out = quickest(&|| watched_field(&state, &core_order(&episodes)).is_some());
        let read = quickest(&|| watched_ids(&state, &episodes).len() == episodes.len());
        assert!(
            read < lay_out * 30,
            "reading took {read:?}, laying out {lay_out:?}"
        );
    }

    /// One episode as the addon lists it, with the bit the core would write for it.
    #[derive(Clone, Debug)]
    struct Listed {
        /// `(season, episode)`, or `None` for a video the addon left unnumbered.
        number: Option<(u32, u32)>,
        released: Option<u32>,
        watched: bool,
    }

    fn day(released: Option<u32>) -> Option<String> {
        released.map(|day| format!("2020-01-{:02}", day + 1))
    }

    fn listing() -> impl Strategy<Value = Vec<Listed>> {
        let numbered = proptest::collection::hash_set((0u32..4, 1u32..5), 0..10);
        let unnumbered = proptest::collection::vec(proptest::option::of(0u32..25), 0..4);
        (
            numbered,
            proptest::collection::vec(proptest::option::of(0u32..25), 10),
            unnumbered,
            proptest::collection::vec(any::<bool>(), 14),
        )
            .prop_map(|(numbered, dates, mut unnumbered, bits)| {
                // Addons list unnumbered videos oldest first, undated ones before dated ones.
                unnumbered.sort();
                let mut listed = numbered
                    .into_iter()
                    .zip(dates)
                    .map(|(number, released)| (Some(number), released))
                    .chain(unnumbered.into_iter().map(|released| (None, released)))
                    .zip(bits)
                    .map(|((number, released), watched)| Listed {
                        number,
                        released,
                        watched,
                    })
                    .collect::<Vec<_>>();
                listed.sort_by_key(|video| video.number.is_none());
                listed
            })
    }

    fn videos(listed: &[Listed]) -> Vec<Video> {
        listed
            .iter()
            .enumerate()
            .map(|(index, video)| {
                let mut json = json!({"id": format!("v{index}"), "title": "t"});
                if let Some((season, episode)) = video.number {
                    json["season"] = season.into();
                    json["episode"] = episode.into();
                }
                if let Some(released) = day(video.released) {
                    json["released"] = format!("{released}T00:00:00.000Z").into();
                }
                serde_json::from_value(json).unwrap()
            })
            .collect()
    }

    /// Episodes as the addon client builds them: an unnumbered video is numbered by its
    /// position in season 1.
    fn episodes(listed: &[Listed]) -> Vec<Episode> {
        listed
            .iter()
            .enumerate()
            .map(|(index, video)| {
                let (season, number) = video.number.unwrap_or((1, index as u32 + 1));
                Episode {
                    id: format!("v{index}"),
                    season,
                    number,
                    numbered: video.number.is_some(),
                    title: "t".into(),
                    overview: None,
                    thumbnail: None,
                    released: day(video.released),
                    runtime: None,
                    streams: None,
                }
            })
            .collect()
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Guards the watched episodes being read off the wrong bits when the sort differs
        /// from the core's, as it did for unnumbered videos (44059ce93).
        #[test]
        fn the_episodes_the_core_marked_watched_are_the_ones_read_back(
            listed in listing(),
            seed in any::<u64>(),
        ) {
            let videos = videos(&listed);
            let mut field = LibraryItemState::default().watched_bitfield(&videos);
            for (video, entry) in videos.iter().zip(&listed) {
                if entry.watched {
                    field.set_video(&video.id, true);
                }
            }
            let state = LibraryItemState {
                watched: Some(field.into()),
                ..Default::default()
            };
            let expected = videos
                .iter()
                .zip(&listed)
                .filter(|(_, entry)| entry.watched)
                .map(|(video, _)| video.id.clone())
                .collect::<HashSet<_>>();
            // The ids reach `watched_ids` in any order.
            let mut episodes = episodes(&listed);
            let mut state_of_rng = seed;
            for index in (1..episodes.len()).rev() {
                state_of_rng = state_of_rng
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                episodes.swap(index, (state_of_rng >> 33) as usize % (index + 1));
            }
            prop_assert_eq!(watched_ids(&state, &episodes), expected);
        }
    }
}
