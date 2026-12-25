use crate::services::Services;
pub use panorama_core::torrent::TorrentProfile;
use panorama_core::{
    media::proxy::ProxyOptions,
    store::{Key, Store},
    torrent::TorrentOptions,
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const KEY: &str = "streamingSettings";
const FOLDER: &str = "Panorama Cache";
const MARKER: &str = ".panorama-cache-v1";
const GIB: u64 = 1 << 30;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub device: crate::device::Device,
    pub hardware: bool,
    /// Works around graphics drivers that show a black or flickering picture. Windows only.
    pub compatible_video: bool,
    /// How much this computer is asked to do; never synced.
    pub performance: crate::performance::Choice,
    /// Parent chosen by the user. Neither engine ever owns that directory.
    pub cache_root: Option<PathBuf>,
    /// Independent on-disk budgets. Zero removes the cap but keeps the disk reserve.
    pub cache_gib: u64,
    pub torrent_cache_gib: u64,
    pub torrent_profile: TorrentProfile,
    pub sources: crate::playback::source_prefs::SourcePrefs,
    /// A party host may stream a video file of its own to friends.
    pub share_files: bool,
    /// The most to send friends of a shared file, in megabits a second. Zero has no limit.
    pub share_mbps: u32,
}

impl Default for Settings {
    fn default() -> Self {
        let options = ProxyOptions::default();
        Self {
            device: Default::default(),
            hardware: true,
            compatible_video: false,
            performance: Default::default(),
            cache_root: None,
            cache_gib: options.cache.max_disk_bytes / GIB,
            torrent_cache_gib: TorrentOptions::default().max_cache_bytes / GIB,
            torrent_profile: TorrentProfile::Default,
            sources: Default::default(),
            share_files: false,
            share_mbps: 0,
        }
    }
}

impl Settings {
    fn valid(&self) -> bool {
        self.cache_gib <= 200
            && self.torrent_cache_gib <= 200
            && self.share_mbps <= 1000
            && self
                .cache_root
                .as_ref()
                .is_none_or(|path| path.is_absolute() && path.to_str().is_some())
    }

    pub(crate) fn load(store: &Store) -> Self {
        Key::pref(KEY)
            .ok()
            .and_then(|key| store.get(&key).ok().flatten())
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .filter(Self::valid)
            .unwrap_or_default()
    }

    fn save(&self, store: &Store) -> Result<(), ()> {
        if !self.valid() {
            return Err(());
        }
        if let Some(root) = &self.cache_root
            && Self::load(store).cache_root != self.cache_root
        {
            prepare_cache(root).map_err(|_| ())?;
        }
        let bytes = serde_json::to_vec(self).map_err(|_| ())?;
        crate::playback::prefs::save(store, KEY, &bytes)
            .then_some(())
            .ok_or(())
    }

    /// The most to send friends of a shared file, in bytes a second.
    pub fn share_limit(&self) -> Option<u64> {
        (self.share_mbps > 0).then(|| u64::from(self.share_mbps) * 1_000_000 / 8)
    }

    /// Parent for both media-cache and torrent-cache. The image cache stays in app data.
    pub fn cache_dir(&self, data_dir: &Path) -> PathBuf {
        self.cache_root
            .as_ref()
            .map_or_else(|| data_dir.to_owned(), |root| root.join(FOLDER))
    }

    pub(crate) fn available_cache_dir(&self, data_dir: &Path) -> PathBuf {
        let dir = self.cache_dir(data_dir);
        if self.cache_root.is_some() && !owned_cache(&dir) {
            return data_dir.to_owned();
        }
        dir
    }

    pub(crate) fn proxy_options(&self, dir: &Path) -> ProxyOptions {
        let mut options = ProxyOptions::default();
        options.cache.directory = dir.join("media-cache");
        options.cache.max_disk_bytes = budget_bytes(self.cache_gib);
        options
    }

    pub(crate) fn torrent_options(&self, dir: &Path) -> TorrentOptions {
        TorrentOptions {
            cache_dir: dir.join("torrent-cache"),
            max_cache_bytes: budget_bytes(self.torrent_cache_gib),
            profile: self.torrent_profile,
            ..Default::default()
        }
    }
}

fn budget_bytes(gib: u64) -> u64 {
    if gib == 0 {
        u64::MAX
    } else {
        gib.saturating_mul(GIB)
    }
}

fn plain_directory(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            // FILE_ATTRIBUTE_REPARSE_POINT
            return false;
        }
    }
    metadata.is_dir()
}

fn owned_cache(dir: &Path) -> bool {
    dir.symlink_metadata()
        .is_ok_and(|meta| plain_directory(&meta))
        && dir
            .join(MARKER)
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file())
        && ["media-cache", "torrent-cache"].iter().all(|name| {
            match dir.join(name).symlink_metadata() {
                Ok(meta) => plain_directory(&meta),
                Err(error) => error.kind() == io::ErrorKind::NotFound,
            }
        })
}

fn prepare_cache(root: &Path) -> io::Result<()> {
    let dir = root.join(FOLDER);
    #[cfg(unix)]
    let created = {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&dir)
    };
    #[cfg(not(unix))]
    let created = fs::create_dir(&dir);
    match created {
        Ok(()) => {
            fs::File::create_new(dir.join(MARKER))?;
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && owned_cache(&dir) => Ok(()),
        Err(error) => Err(error),
    }
}

impl Services {
    /// Saves what the graphics driver is known to fail at, or that it no longer is, when that
    /// changed since it was last saved.
    pub(crate) fn keep_fallback(&self) {
        if let Some(writer) = &self.prefs_writer
            && let Some(bytes) = self.performance.unsaved_fallback()
        {
            writer.save(crate::performance::FALLBACK_KEY, bytes);
        }
    }

    /// The saved settings, from memory: the UI thread asks on every party tick.
    pub fn settings(&self) -> Settings {
        self.saved_settings
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn save_settings(&self, next: &Settings) -> Result<(), ()> {
        if let Some(store) = self.store.as_deref() {
            next.save(store)?;
            *self
                .saved_settings
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = next.clone();
            self.device.set(next.device);
        }
        self.performance.choose(next.performance, next.hardware);
        self.keep_fallback();
        Ok(())
    }

    /// Reads the latest saved settings, applies `change`, and writes the result under one lock so
    /// concurrent edits from Settings and the Sources sheet cannot overwrite each other.
    pub(crate) fn update_settings(
        &self,
        change: impl FnOnce(&mut Settings),
    ) -> Result<Settings, Box<Settings>> {
        let _guard = self
            .settings_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous = self.settings();
        let mut next = previous.clone();
        change(&mut next);
        self.save_settings(&next)
            .map(|()| next)
            .map_err(|()| Box::new(previous))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::performance::Choice;

    /// Earlier versions wrote the streaming mode and the buffering switch, on or off.
    #[test]
    fn settings_saved_with_the_removed_streaming_modes_keep_everything_else() {
        let store = Store::open_in_memory().unwrap();
        let saved = Settings {
            hardware: false,
            compatible_video: true,
            cache_gib: 16,
            torrent_cache_gib: 50,
            torrent_profile: TorrentProfile::Fast,
            share_files: true,
            share_mbps: 20,
            ..Default::default()
        };
        for (adaptive, adaptive_transfer) in [(false, false), (false, true), (true, true)] {
            let mut old = serde_json::to_value(&saved).unwrap();
            old["adaptive"] = adaptive.into();
            old["adaptive_transfer"] = adaptive_transfer.into();
            old["adaptive_concurrency"] = adaptive.into();
            old["adaptive_buffering"] = adaptive.into();
            let bytes = serde_json::to_vec(&old).unwrap();
            store.set(&Key::pref(KEY).unwrap(), &bytes).unwrap();
            assert!(Settings::load(&store) == saved, "{old}");
        }
        // Saving again leaves them behind.
        saved.save(&store).unwrap();
        let bytes = store.get(&Key::pref(KEY).unwrap()).unwrap().unwrap();
        assert!(!String::from_utf8(bytes).unwrap().contains("adaptive"));
    }

    #[test]
    fn playback_preferences_round_trip_and_invalid_writes_leave_the_last_good_value() {
        let store = Store::open_in_memory().unwrap();
        let mut settings = Settings::load(&store);
        assert!(settings.hardware);
        assert_eq!(settings.cache_gib, 2);
        settings.hardware = false;
        settings.cache_gib = 8;
        settings.save(&store).unwrap();
        let restored = Settings::load(&store);
        assert!(restored == settings);
        let options = restored.proxy_options(Path::new("example"));
        assert_eq!(options.cache.max_disk_bytes, 8 * GIB);
        settings.cache_gib = u64::MAX;
        assert!(settings.save(&store).is_err());
        assert!(Settings::load(&store) == restored);
        settings.cache_gib = 1;
        settings.cache_root = Some(PathBuf::from("relative"));
        assert!(settings.save(&store).is_err());
    }

    #[test]
    fn legacy_settings_keep_their_budgets_and_profile() {
        let old: Settings = serde_json::from_str(r#"{"cache_gib":4,"hardware":false}"#).unwrap();
        assert_eq!(old.cache_gib, 4);
        assert!(!old.hardware);
        assert_eq!(old.torrent_cache_gib, 10);
        assert_eq!(old.torrent_profile, TorrentProfile::Default);
        assert_eq!(old.performance, Choice::Automatic);
        assert!(!old.compatible_video);
    }

    #[test]
    fn a_chosen_performance_profile_survives_relaunch() {
        let store = Store::open_in_memory().unwrap();
        for choice in Choice::ALL {
            let settings = Settings {
                performance: choice,
                ..Default::default()
            };
            settings.save(&store).unwrap();
            assert_eq!(Settings::load(&store).performance, choice);
        }
    }

    #[test]
    fn new_cache_limits_and_profile_survive_restart_and_reach_both_engines() {
        let store = Store::open_in_memory().unwrap();
        let path = Path::new("cache");
        let mut prefs = Settings {
            torrent_profile: TorrentProfile::UltraFast,
            ..Default::default()
        };
        for gib in [2, 5, 10, 50, 100, 200, 0] {
            prefs.cache_gib = gib;
            prefs.torrent_cache_gib = gib;
            prefs.save(&store).unwrap();
            let saved = Settings::load(&store);
            let proxy = saved.proxy_options(path);
            let torrent = saved.torrent_options(path);
            let expected = if gib == 0 { u64::MAX } else { gib * GIB };
            assert_eq!(proxy.cache.max_disk_bytes, expected);
            assert_eq!(proxy.cache.reserve_free_bytes, GIB);
            assert_eq!(torrent.max_cache_bytes, expected);
            assert_eq!(torrent.profile, TorrentProfile::UltraFast);
        }
        prefs.torrent_cache_gib = 201;
        assert!(prefs.save(&store).is_err());
        assert_eq!(Settings::load(&store).torrent_cache_gib, 0);
    }

    #[test]
    fn custom_cache_requires_a_dedicated_directory_and_falls_back_when_unavailable() {
        let temp = crate::services::FixtureFile::unique();
        let root = temp.path();
        fs::create_dir(root).unwrap();
        let folder = root.join(FOLDER);
        fs::create_dir(&folder).unwrap();
        let store = Store::open_in_memory().unwrap();
        let settings = Settings {
            cache_root: Some(root.to_owned()),
            ..Default::default()
        };
        assert!(settings.save(&store).is_err());
        fs::remove_dir(&folder).unwrap();
        settings.save(&store).unwrap();
        let restored = Settings::load(&store);
        assert!(restored == settings);
        let fallback = Path::new("app-data");
        assert_eq!(restored.available_cache_dir(fallback), folder);
        restored.save(&store).unwrap();
        fs::remove_file(folder.join(MARKER)).unwrap();
        fs::remove_dir(folder).unwrap();
        fs::remove_dir(root).unwrap();
        assert_eq!(restored.available_cache_dir(fallback), fallback);
        let mut disconnected = restored;
        disconnected.hardware = false;
        disconnected.save(&store).unwrap();
        assert!(!root.exists());
    }
}
