//! What this computer remembers about a show between episodes: the release and the audio it was
//! last watched with, and where each episode was left. The account keeps one position per show,
//! so opening episode 5 for a moment would otherwise lose the place in episode 3.
use super::model::Track;
use crate::{routes::player::subtitles::language_id, services::Services};
use panorama_core::{
    store::{Key, StoreError},
    stremio::ResumePoint,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// The release and audio a show goes on with.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SeriesHabits {
    /// The addon's name for the release, shared by its episodes.
    #[serde(default)]
    pub binge_group: Option<String>,
    #[serde(default)]
    pub audio: Option<AudioHabit>,
}

/// An audio track chosen by hand, told apart from others in its language by its title.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioHabit {
    language: String,
    label: String,
}

impl AudioHabit {
    /// `None` for a track that names no language: nothing would find it in the next file.
    pub fn of(track: &Track) -> Option<Self> {
        Some(Self {
            language: language_id(track.lang.as_deref(), Some(&track.label))?
                .code()
                .to_owned(),
            label: track.label.clone(),
        })
    }

    /// The track to switch to: the one of the same name, else the first in the language that
    /// is no commentary. `None` when that one already plays or the file has none.
    pub fn find(&self, tracks: &[Track]) -> Option<i64> {
        let ours: Vec<_> = tracks
            .iter()
            .filter(|track| Self::of(track).is_some_and(|other| other.language == self.language))
            .collect();
        let commentary = |track: &&&Track| {
            let label = format!(
                "{} {}",
                track.label,
                track.description.as_deref().unwrap_or("")
            );
            label.to_lowercase().contains("comment")
        };
        let found = ours
            .iter()
            .find(|track| track.label == self.label)
            .or_else(|| (ours.iter()).find(|track| track.selected && !commentary(track)))
            .or_else(|| ours.iter().find(|track| !commentary(track)))?;
        (!found.selected).then_some(found.id)
    }
}

/// Where one episode was left.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Left {
    video_id: String,
    offset_secs: f64,
    duration_secs: f64,
}

/// How many episodes of a show keep their place.
const EPISODES: usize = 20;
/// The account's own rule for a position worth resuming.
const MIN_OFFSET_SECS: f64 = 30.0;
const MIN_LEFT_SECS: f64 = 60.0;

/// Where a show's episodes were left, the latest first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EpisodeResumes(Vec<Left>);

impl EpisodeResumes {
    /// Notes that `video_id` stopped at `offset_secs`. One stopped in its last minute is done;
    /// one that barely started keeps the place it had.
    pub fn leave(&mut self, video_id: &str, offset_secs: f64, duration_secs: f64) {
        if !(offset_secs.is_finite() && duration_secs.is_finite()) || offset_secs < MIN_OFFSET_SECS
        {
            return;
        }
        self.forget(video_id);
        if duration_secs - offset_secs >= MIN_LEFT_SECS {
            let left = Left {
                video_id: video_id.to_owned(),
                offset_secs,
                duration_secs,
            };
            self.0.insert(0, left);
            self.0.truncate(EPISODES);
        }
    }

    /// `video_id` was finished, or marked watched.
    pub fn forget(&mut self, video_id: &str) {
        self.0.retain(|left| left.video_id != video_id);
    }

    pub fn get(&self, video_id: &str) -> Option<ResumePoint> {
        let left = self.0.iter().find(|left| left.video_id == video_id)?;
        Some(ResumePoint {
            offset_secs: left.offset_secs,
            duration_secs: left.duration_secs,
            video_id: Some(left.video_id.clone()),
        })
    }
}

impl Services {
    fn kept<T: DeserializeOwned + Default>(&self, key: Result<Key, StoreError>) -> T {
        let bytes = (self.store.as_ref())
            .zip(key.ok())
            .and_then(|(store, key)| store.get(&key).ok()?);
        bytes
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn keep<T: Serialize>(&self, key: Result<Key, StoreError>, value: &T) {
        if let (Some(store), Ok(key), Ok(bytes)) = (&self.store, key, serde_json::to_vec(value)) {
            let _ = store.set(&key, &bytes);
        }
    }

    pub fn series_habits(&self, show_id: &str) -> SeriesHabits {
        self.kept(Key::series_habits(show_id))
    }

    /// Changes what is remembered about a show. Written even when nothing did change, since the
    /// row ages out with the cache and every call here means the show is being watched. Blocks
    /// on the store, so not for the UI thread.
    pub fn update_series_habits(&self, show_id: &str, change: impl FnOnce(&mut SeriesHabits)) {
        let _writing = self.habits_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut habits = self.series_habits(show_id);
        change(&mut habits);
        self.keep(Key::series_habits(show_id), &habits);
    }

    pub fn episode_resumes(&self, show_id: &str) -> EpisodeResumes {
        self.kept(Key::episode_resumes(show_id))
    }

    /// Drops the places of episodes the account took as watched. A refused mark keeps them.
    pub(crate) fn forget_marked(&self, show_id: &str, ids: &[String], marked: bool) {
        if marked {
            self.update_episode_resumes(show_id, |kept| {
                ids.iter().for_each(|id| kept.forget(id));
            });
        }
    }

    /// Like [`Services::update_series_habits`], for the places its episodes were left at.
    pub fn update_episode_resumes(&self, show_id: &str, change: impl FnOnce(&mut EpisodeResumes)) {
        let _writing = self.habits_lock.lock().unwrap_or_else(|p| p.into_inner());
        let before = self.episode_resumes(show_id);
        let mut resumes = before.clone();
        change(&mut resumes);
        if resumes != before {
            self.keep(Key::episode_resumes(show_id), &resumes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: i64, lang: &str, label: &str, selected: bool) -> Track {
        Track {
            id,
            label: label.into(),
            description: None,
            lang: Some(lang.into()),
            codec: None,
            selected,
            external: false,
            source: None,
        }
    }

    #[test]
    fn a_commentary_already_playing_is_left_unless_it_was_chosen_by_name() {
        let tracks = [
            track(1, "eng", "Director's commentary", true),
            track(2, "eng", "English 5.1", false),
        ];
        let habit = |label| AudioHabit::of(&track(9, "eng", label, true)).unwrap();
        assert_eq!(habit("English").find(&tracks), Some(2));
        assert_eq!(habit("Director's commentary").find(&tracks), None);
    }

    #[test]
    fn the_next_episode_opens_in_the_audio_language_chosen_last() {
        let japanese = AudioHabit::of(&track(2, "jpn", "Japanese", true)).unwrap();
        let next = [
            track(1, "eng", "English", true),
            track(2, "ja", "Director's commentary", false),
            track(3, "ja", "Stereo", false),
        ];
        assert_eq!(japanese.find(&next), Some(3));
        let named = [
            track(1, "ja", "Stereo", true),
            track(4, "jpn", "Japanese", false),
        ];
        assert_eq!(japanese.find(&named), Some(4), "the track of the same name");
        assert_eq!(japanese.find(&next[..1]), None, "a file without it");
        let playing = [
            track(1, "ja", "Surround", true),
            track(2, "ja", "Stereo", false),
        ];
        assert_eq!(japanese.find(&playing), None, "already in it");
        assert_eq!(AudioHabit::of(&track(1, "", "Track 1", true)), None);
    }

    #[test]
    fn opening_another_episode_keeps_the_place_in_the_first() {
        let mut resumes = EpisodeResumes::default();
        resumes.leave("e3", 900.0, 2400.0);
        resumes.leave("e5", 12.0, 2400.0);
        assert_eq!(resumes.get("e3").unwrap().offset_secs, 900.0);
        assert_eq!(resumes.get("e5"), None, "barely opened");
        resumes.leave("e3", 5.0, 2400.0);
        assert_eq!(resumes.get("e3").unwrap().offset_secs, 900.0);
        resumes.leave("e3", 2390.0, 2400.0);
        assert_eq!(resumes.get("e3"), None, "finished");
    }

    #[test]
    fn only_the_latest_episodes_keep_a_place() {
        let mut resumes = EpisodeResumes::default();
        for episode in 0..EPISODES + 5 {
            resumes.leave(&format!("e{episode}"), 900.0, 2400.0);
        }
        assert_eq!(resumes.0.len(), EPISODES);
        assert_eq!(resumes.get("e4"), None);
        assert!(resumes.get("e5").is_some());
    }
}
