//! Newer versions of Panorama, found on GitHub and installed only when asked.
//!
//! Panorama looks at launch, every [`EVERY`] while open, when its window comes back to the front
//! and when asked from Settings or the Mac menu. A newer version shows the sidebar's update item,
//! whose dialog lists what changed. Nothing downloads or installs until Update is pressed: on a
//! Windows install made by `PanoramaApp-win-Setup.exe` Velopack downloads it and restarts into it;
//! anywhere else the installer opens in the browser.
pub mod feed;
pub mod notes;
#[cfg(any(windows, test))]
mod source;

use crate::{app_state::AppState, services::Job};
pub use feed::{Release, Version};
use gpui::{App, Context, Entity, Task};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::runtime::Handle;

/// The newest release's files, where `vpk upload github` puts the Velopack feed and packages.
/// Read as plain downloads, not through GitHub's API and its hourly limit.
#[cfg(target_os = "windows")]
const PACKAGES: &str = "https://github.com/PaulusBilly/panorama/releases/latest/download";

/// How often a running Panorama looks again. One small request each time.
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// Coming back to the window looks again, but not more often than this.
const AGAIN_AFTER: Duration = Duration::from_secs(60);
/// How often the dialog's progress bar reads the download's progress.
const PROGRESS_EVERY: Duration = Duration::from_millis(200);

/// A newer version on GitHub.
#[derive(Clone, Debug)]
pub struct Available {
    pub version: Version,
    /// Every release since this one, newest first. `None` when GitHub wouldn't list them.
    pub releases: Option<Vec<Release>>,
}

impl Available {
    /// The newest release's installer for this computer, or its page.
    pub fn installer(&self) -> String {
        self.releases
            .as_ref()
            .and_then(|releases| releases.first())
            .filter(|release| release.version == self.version)
            .map_or_else(
                || feed::PAGE.to_string(),
                |release| release.installer.clone(),
            )
    }
}

/// What the last check found, for Settings and the dialog to say.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    UpToDate,
    Failed,
}

/// How far Update has got.
#[derive(Clone, Default)]
pub enum Install {
    #[default]
    Idle,
    /// Downloading, with the percent done.
    Downloading(u8),
    /// Downloaded; restarting puts it in place.
    Ready(Ready),
    /// The installer opened in the browser.
    Opened,
    Failed,
}

/// Everything Panorama knows about updates.
#[derive(Default)]
pub struct Updates {
    pub checking: bool,
    pub outcome: Option<Outcome>,
    pub available: Option<Available>,
    pub install: Install,
    last: Option<Instant>,
    check: Option<Task<()>>,
    schedule: Option<Task<()>>,
    download: Option<Task<()>>,
}

/// One check's answer: the newest version and, when it is newer and wasn't known yet, its notes.
type Found = Result<Option<(Version, Option<Vec<Release>>)>, ()>;

impl Updates {
    /// Starts a check unless one is running, or, when nobody asked, one ran in the last
    /// [`AGAIN_AFTER`].
    fn should_check(&self, asked: bool, now: Instant) -> bool {
        !self.checking
            && (asked
                || self
                    .last
                    .is_none_or(|last| now.duration_since(last) >= AGAIN_AFTER))
    }

    /// The version whose notes are already known, so a check needn't ask for them again.
    fn known(&self) -> Option<Version> {
        self.available
            .as_ref()
            .filter(|available| available.releases.is_some())
            .map(|available| available.version)
    }

    fn finish(&mut self, found: Found) {
        self.checking = false;
        match found {
            Err(()) => self.outcome = Some(Outcome::Failed),
            Ok(None) => {
                self.outcome = Some(Outcome::UpToDate);
                self.available = None;
            }
            Ok(Some((version, releases))) => {
                self.outcome = None;
                let previous = self.available.take();
                let same = previous
                    .as_ref()
                    .is_some_and(|available| available.version == version);
                // A newer version than the one being installed starts Update over.
                if !same && !matches!(self.install, Install::Downloading(_)) {
                    self.install = Install::Idle;
                }
                let kept = previous
                    .filter(|_| same)
                    .and_then(|available| available.releases);
                self.available = Some(Available {
                    version,
                    releases: releases.or(kept),
                });
            }
        }
    }

    /// Made-up update state for `--update` captures.
    pub fn capture(state: &str) -> Self {
        const NEWER: &str = "<p><strong>Everyone in a watch party needs Panorama 0.3.5.</strong> Update before hosting or joining.</p>\
            <h2>Updates</h2><ul>\
            <li><strong>You choose when to update.</strong> A new version shows in the sidebar with what changed, and installs only when you press Update.</li>\
            <li>Settings → Controls → Check for updates looks right away. On a Mac it's also in the Panorama menu.</li></ul>\
            <h2>Watch parties</h2><ul>\
            <li>Join watch party moved into the sidebar, above Settings.</li>\
            <li>Joining a party on another version says who needs to update.</li></ul>\
            <h2>Download</h2><ul><li><a href=\"https://example.com\">Mac</a></li></ul>";
        const OLDER: &str = "<p>Smoother playback on shared TorBox accounts.</p><ul>\
            <li>Parties pause less when a friend's copy is still loading.</li>\
            <li>Subtitles keep their place after a seek.</li></ul>";
        let release = |version: &str, date: &str, text: &str| Release {
            version: Version::parse(version).expect("a capture version"),
            date: Some(date.into()),
            notes: notes::parse(text),
            installer: feed::PAGE.into(),
        };
        let available = Available {
            version: Version::parse("0.3.5").expect("a capture version"),
            releases: Some(vec![
                release("0.3.5", "20 Dec 2026", NEWER),
                release("0.3.4", "17 Dec 2026", OLDER),
            ]),
        };
        let mut updates = Self::default();
        match state {
            "checking" => updates.checking = true,
            "current" => updates.outcome = Some(Outcome::UpToDate),
            "failed" => updates.outcome = Some(Outcome::Failed),
            _ => {
                updates.install = match state {
                    "downloading" => Install::Downloading(40),
                    "ready" => Install::Ready(Ready::preview("0.3.5")),
                    "opened" => Install::Opened,
                    "install-failed" => Install::Failed,
                    _ => Install::Idle,
                };
                updates.available = Some(available);
            }
        }
        updates
    }
}

impl AppState {
    /// Looks now and then every [`EVERY`] while Panorama is open.
    pub fn watch_updates(&mut self, cx: &mut Context<Self>) {
        self.updates.schedule = Some(cx.spawn(async move |state, cx| {
            loop {
                if state
                    .update(cx, |state, cx| state.check_updates(false, cx))
                    .is_err()
                {
                    return;
                }
                cx.background_executor().timer(EVERY).await;
            }
        }));
    }

    /// Asks GitHub for the newest version. `asked` is a person pressing Check for updates, which
    /// always looks.
    pub fn check_updates(&mut self, asked: bool, cx: &mut Context<Self>) {
        // Captures and fixture runs never watch, so only a person asking looks.
        let watching = self.updates.schedule.is_some();
        if !(asked || watching) || !self.updates.should_check(asked, Instant::now()) {
            return;
        }
        let Some(services) = self.services.clone() else {
            return;
        };
        self.updates.checking = true;
        self.updates.last = Some(Instant::now());
        if asked {
            self.updates.outcome = None;
        }
        cx.notify();
        let known = self.updates.known();
        let job = Job(services.runtime.spawn(async move {
            let latest = feed::latest().await.map_err(|_| ())?;
            if latest <= Version::current() {
                return Ok(None);
            }
            let releases = if known == Some(latest) {
                None
            } else {
                feed::since(Version::current()).await.ok()
            };
            Ok(Some((latest, releases)))
        }));
        self.updates.check = Some(cx.spawn(async move |state, cx| {
            let mut job = job;
            let found = (&mut job.0).await.unwrap_or(Err(()));
            let _ = state.update(cx, |state, cx| {
                state.updates.finish(found);
                cx.notify();
            });
        }));
    }

    /// Update: restarts into a downloaded version, downloads one on a Windows install, or opens
    /// the installer in the browser. Returns whether the caller should restart now.
    pub fn install_update(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(available) = self.updates.available.clone() else {
            return false;
        };
        match self.updates.install {
            Install::Ready(_) => return true,
            Install::Downloading(_) => return false,
            _ => {}
        }
        let installer = available.installer();
        if !cfg!(target_os = "windows") {
            cx.open_url(&installer);
            self.updates.install = Install::Opened;
            cx.notify();
            return false;
        }
        let Some(services) = self.services.clone() else {
            return false;
        };
        let progress = Arc::new(AtomicU8::new(0));
        self.updates.install = Install::Downloading(0);
        cx.notify();
        let job = Job(services.runtime.spawn_blocking({
            let progress = progress.clone();
            let runtime = services.runtime.clone();
            move || download(progress, runtime)
        }));
        self.updates.download = Some(cx.spawn(async move |state, cx| {
            let mut job = job;
            loop {
                if job.0.is_finished() {
                    break;
                }
                let percent = progress.load(Ordering::Relaxed);
                let _ = state.update(cx, |state, cx| {
                    if matches!(state.updates.install, Install::Downloading(_)) {
                        state.updates.install = Install::Downloading(percent);
                        cx.notify();
                    }
                });
                cx.background_executor().timer(PROGRESS_EVERY).await;
            }
            let fetched = (&mut job.0).await.unwrap_or(Err(Fetch::Failed));
            let _ = state.update(cx, |state, cx| {
                state.updates.install = match fetched {
                    Ok(ready) => Install::Ready(ready),
                    Err(Fetch::NotInstalled) => {
                        cx.open_url(&installer);
                        Install::Opened
                    }
                    Err(Fetch::Failed) => Install::Failed,
                };
                cx.notify();
            });
        }));
        false
    }
}

/// A newer version, downloaded and waiting to replace this one.
#[derive(Clone)]
pub struct Ready {
    pub version: String,
    /// Absent on a preview, which shows the prompt and applies nothing.
    #[cfg(target_os = "windows")]
    inner: Option<Arc<(velopack::UpdateManager, velopack::VelopackAsset)>>,
}

impl Ready {
    /// A made-up ready update, for captures.
    pub fn preview(version: &str) -> Self {
        Self {
            version: version.into(),
            #[cfg(target_os = "windows")]
            inner: None,
        }
    }
}

enum Fetch {
    /// Not a Velopack install, such as a zip or a dev build: the browser gets the installer.
    NotInstalled,
    Failed,
}

#[cfg(target_os = "windows")]
fn download(progress: Arc<AtomicU8>, runtime: Handle) -> Result<Ready, Fetch> {
    use velopack::{UpdateCheck, UpdateManager};
    let log = |message: String| crate::debug::log(format!("Update: {message}"));
    let packages = source::Packages::new(PACKAGES, runtime).map_err(|error| {
        log(format!("no client: {error}"));
        Fetch::Failed
    })?;
    let manager = UpdateManager::new(packages, None, None).map_err(|_| Fetch::NotInstalled)?;
    let ready = |manager: UpdateManager, asset: velopack::VelopackAsset| Ready {
        version: asset.Version.clone(),
        inner: Some(Arc::new((manager, asset))),
    };
    let (info, answered) = match manager.check_for_updates() {
        Ok(UpdateCheck::UpdateAvailable(info)) => (Some(*info), true),
        Ok(_) => {
            log("the feed has nothing newer".into());
            (None, true)
        }
        Err(error) => {
            log(format!("check failed: {error}"));
            (None, false)
        }
    };
    // Downloaded on an earlier run and never applied; a newer release may be out since.
    let feed = if answered {
        source::Feed::Answered(info.as_ref().map(|info| &*info.TargetFullRelease.Version))
    } else {
        source::Feed::Unreachable
    };
    if let Some(asset) = manager.get_update_pending_restart()
        && source::keep_pending(&asset.Version, feed)
    {
        return Ok(ready(manager, asset));
    }
    let info = info.ok_or(Fetch::Failed)?;
    let (sender, received) = std::sync::mpsc::channel::<i16>();
    let watcher = std::thread::spawn(move || {
        for percent in received {
            progress.store(percent.clamp(0, 100) as u8, Ordering::Relaxed);
        }
    });
    let downloaded = manager.download_updates(&info, Some(sender));
    let _ = watcher.join();
    if let Err(error) = downloaded {
        log(format!("download failed: {error}"));
        return Err(Fetch::Failed);
    }
    Ok(ready(manager, info.TargetFullRelease))
}

#[cfg(not(target_os = "windows"))]
fn download(_: Arc<AtomicU8>, _: Handle) -> Result<Ready, Fetch> {
    Err(Fetch::NotInstalled)
}

/// Runs Velopack's install, update and uninstall hooks. Must come before argument parsing: a hook
/// launch carries Velopack's own flags and exits once its hook has run.
pub fn startup() {
    #[cfg(target_os = "windows")]
    velopack::VelopackApp::build()
        // A second launch from an invite link must never apply an update under the open window.
        .set_auto_apply_on_startup(false)
        .on_before_uninstall_fast_callback(|_| crate::link_handler::unregister())
        .run();
}

/// Starts looking for updates, unless this is a capture or a fixture run.
pub fn check(state: Entity<AppState>, cx: &mut App) {
    state.update(cx, |state, cx| state.watch_updates(cx));
}

/// Hands `ready` to Velopack's updater, which waits for this process to exit, swaps in the new
/// version and opens it. Returns whether the updater started; only then should the caller quit.
pub fn apply_after_exit(ready: &Ready) -> bool {
    #[cfg(target_os = "windows")]
    {
        let Some(inner) = &ready.inner else {
            return false;
        };
        let (manager, asset) = &**inner;
        match manager.wait_exit_then_apply_updates(asset, false, true, Vec::<String>::new()) {
            Ok(()) => true,
            Err(error) => {
                crate::debug::log(format!(
                    "Update: apply of {} failed: {error}",
                    ready.version
                ));
                false
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = ready;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    fn release(version: &str) -> Release {
        Release {
            version: v(version),
            date: None,
            notes: Vec::new(),
            installer: format!("https://github.com/x/{version}.dmg"),
        }
    }

    #[test]
    fn only_a_person_asking_looks_again_within_a_minute() {
        let now = Instant::now();
        let mut updates = Updates::default();
        assert!(updates.should_check(false, now));
        updates.last = Some(now);
        assert!(!updates.should_check(false, now + Duration::from_secs(30)));
        assert!(updates.should_check(true, now + Duration::from_secs(30)));
        assert!(updates.should_check(false, now + AGAIN_AFTER));
        updates.checking = true;
        assert!(!updates.should_check(true, now + AGAIN_AFTER));
    }

    #[test]
    fn a_failed_check_keeps_the_update_it_already_found() {
        let mut updates = Updates::default();
        updates.finish(Ok(Some((v("0.3.4"), Some(vec![release("0.3.4")])))));
        assert_eq!(updates.known(), Some(v("0.3.4")));
        updates.finish(Err(()));
        assert_eq!(updates.outcome, Some(Outcome::Failed));
        assert_eq!(updates.available.as_ref().unwrap().version, v("0.3.4"));
        updates.finish(Ok(None));
        assert_eq!(updates.outcome, Some(Outcome::UpToDate));
        assert!(updates.available.is_none());
    }

    #[test]
    fn the_same_version_keeps_its_notes_and_a_newer_one_brings_its_own() {
        let mut updates = Updates::default();
        updates.finish(Ok(Some((v("0.3.4"), Some(vec![release("0.3.4")])))));
        updates.finish(Ok(Some((v("0.3.4"), None))));
        let available = updates.available.clone().unwrap();
        assert_eq!(available.releases.as_ref().map(Vec::len), Some(1));
        assert!(available.installer().ends_with("0.3.4.dmg"));
        updates.finish(Ok(Some((v("0.3.5"), None))));
        let available = updates.available.clone().unwrap();
        assert!(available.releases.is_none());
        assert_eq!(available.installer(), feed::PAGE);
    }

    #[test]
    fn a_newer_version_lets_update_be_pressed_again() {
        let mut updates = Updates::default();
        updates.finish(Ok(Some((v("0.3.4"), Some(vec![release("0.3.4")])))));
        updates.install = Install::Opened;
        updates.finish(Ok(Some((v("0.3.4"), None))));
        assert!(matches!(updates.install, Install::Opened));
        updates.finish(Ok(Some((v("0.3.5"), Some(vec![release("0.3.5")])))));
        assert!(matches!(updates.install, Install::Idle));
    }

    #[test]
    fn the_installer_belongs_to_the_newest_release_only() {
        let available = Available {
            version: v("0.3.5"),
            releases: Some(vec![release("0.3.4")]),
        };
        assert_eq!(available.installer(), feed::PAGE);
    }
}
