//! Settings' Test playback: a six-second generated clip in this install's real player, over the
//! whole window because video is drawn beneath it. It is not a film: nothing reaches the
//! history, the account, a party or the network, and the clip is deleted afterwards.
use crate::theme::space;
use crate::{
    app::AppShell,
    app_state::AppState,
    button::Button,
    playback::{
        host::{Command, PlaybackHost},
        model::{HostEvent, PlaybackError, PlaybackModel, Status},
        output::{self, PlaybackSettings},
        selection::{PlaybackSelection, SourceRef, StartMode},
        surface::{SurfaceRect, physical_rect, top_inset},
    },
    services::Services,
    theme::{Theme, Typography},
};
use futures::StreamExt;
use gpui::{Context, Entity, FocusHandle, Render, Task, WeakEntity, Window, div, prelude::*, px};
use panorama_core::addons::FilmDetails;
use std::{path::PathBuf, sync::Arc, time::Duration};

const CLIP: &[u8] = include_bytes!("../assets/playback/test.mp4");
/// Six seconds of clip, with room for a slow graphics driver to start and for one recovery.
const DEADLINE: Duration = Duration::from_secs(40);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The player reached the end with a picture decoded. Only a person can say it was seen.
    Played,
    /// It reached the end, but never reported a picture.
    NoPicture,
    Failed(PlaybackError),
    /// The clip couldn't be written to the temporary folder.
    NoClip,
    TimedOut,
    Stopped,
}

impl Outcome {
    pub fn text(self) -> &'static str {
        match self {
            Self::Played => {
                "The player finished the clip. If you didn’t see it move or hear the tone, the problem is on this computer."
            }
            Self::NoPicture => {
                "The player finished the clip without reporting a picture. Update your graphics driver, then test again."
            }
            Self::Failed(error) => error.message(),
            Self::NoClip => {
                "Panorama couldn’t save the clip. Free some disk space, then test again."
            }
            Self::TimedOut => {
                "The clip didn’t finish within 40 seconds. Restart Panorama, then test again."
            }
            Self::Stopped => "You stopped the test before the clip finished.",
        }
    }
}

/// The clip on disk, deleted on drop.
struct Clip(PathBuf);

impl Clip {
    fn write() -> std::io::Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        Self::write_at(std::env::temp_dir().join(format!(
            "panorama-playback-test-{}-{nanos:x}.mp4",
            std::process::id()
        )))
    }

    fn write_at(path: PathBuf) -> std::io::Result<Self> {
        use std::io::Write;
        let mut file = std::fs::File::create_new(&path)?;
        let clip = Self(path);
        let result = file.write_all(CLIP);
        drop(file);
        result.map(|_| clip)
    }
}

impl Drop for Clip {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The player and its clip, which Windows can delete only once the player has closed it.
pub struct Host {
    player: PlaybackHost,
    _clip: Clip,
}

impl Host {
    fn start(services: &Arc<Services>) -> std::io::Result<Self> {
        let clip = Clip::write()?;
        Ok(Self {
            player: PlaybackHost::test(services, clip.0.clone()),
            _clip: clip,
        })
    }

    pub async fn close(self) {
        let _ = self.player.shutdown().await;
    }
}

/// No sources, so a failure is shown instead of sending the player on to another one.
fn selection() -> PlaybackSelection {
    PlaybackSelection {
        film: FilmDetails {
            id: "playback-test".into(),
            kind: Default::default(),
            name: "Test clip".into(),
            original_name: None,
            release_info: None,
            released: None,
            runtime: None,
            genres: vec![],
            description: None,
            director: vec![],
            origin_country: None,
            cast: vec![],
            people: vec![],
            poster: None,
            background: None,
            logo: None,
            imdb_rating: None,
            links: vec![],
            episodes: vec![],
        },
        video_id: "playback-test".into(),
        groups: Default::default(),
        source: SourceRef::default(),
        start: StartMode::Restart,
        meta_base: None,
        subtitles: vec![],
        late_subtitles: None,
    }
}

/// How a test in this state has ended, if it has.
fn outcome(model: &PlaybackModel) -> Option<Outcome> {
    match model.status {
        Status::Ended if model.picture_on_screen() => Some(Outcome::Played),
        Status::Ended => Some(Outcome::NoPicture),
        Status::Error(error) => Some(Outcome::Failed(error)),
        _ => None,
    }
}

pub struct PlaybackTest {
    shell: WeakEntity<AppShell>,
    state: Entity<AppState>,
    output: PlaybackSettings,
    model: PlaybackModel,
    mounted: bool,
    focus: FocusHandle,
    rect: Option<SurfaceRect>,
    #[cfg(any(windows, target_os = "macos"))]
    surface: Option<panorama_mpv::VideoSurface>,
    _events: Option<Task<()>>,
    _deadline: Option<Task<()>>,
    _resized: Option<gpui::Subscription>,
}

impl PlaybackTest {
    fn new(
        shell: WeakEntity<AppShell>,
        state: Entity<AppState>,
        output: PlaybackSettings,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut model = PlaybackModel::new("Test clip".into(), SourceRef::default());
        model.apply(HostEvent::Resolving);
        Self {
            shell,
            state,
            output,
            model,
            mounted: false,
            focus: cx.focus_handle(),
            rect: None,
            #[cfg(any(windows, target_os = "macos"))]
            surface: None,
            _events: None,
            _deadline: None,
            _resized: None,
        }
    }

    /// Long enough after the first picture for a capture to show it.
    pub fn capture_ready(&self) -> bool {
        self.model.picture_on_screen() && self.model.time.is_some_and(|time| time >= 1.0)
    }

    /// The surface needs the window, which only drawing has.
    fn mount(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.mounted, true) {
            return;
        }
        window.focus(&self.focus, cx);
        let Some(services) = self.state.read(cx).services.clone() else {
            return self.finish(Outcome::Stopped, cx);
        };
        let Ok(mut host) = Host::start(&services) else {
            return self.finish(Outcome::NoClip, cx);
        };
        if let Some(mut events) = host.player.events() {
            self._events = Some(cx.spawn(async move |test, cx| {
                while let Some(event) = events.next().await {
                    if test.update(cx, |test, cx| test.heard(event, cx)).is_err() {
                        break;
                    }
                }
            }));
        }
        self._deadline = Some(cx.spawn(async move |test, cx| {
            cx.background_executor().timer(DEADLINE).await;
            let _ = test.update(cx, |test, cx| test.finish(Outcome::TimedOut, cx));
        }));
        self._resized = Some(cx.observe_window_bounds(window, |_, _, cx| cx.notify()));
        #[cfg(any(windows, target_os = "macos"))]
        match panorama_mpv::VideoSurface::from_window(window) {
            Ok(surface) => {
                host.player.send(Command::Start {
                    window: surface.raw_window(),
                    selection: Box::new(selection()),
                });
                host.player.send(Command::Output(output::properties(
                    &self.output,
                    output::HINT_SUPPORTED,
                    output::Situation {
                        solo: true,
                        hdr: None,
                    },
                )));
                self.surface = Some(surface);
                self.place(window);
                if let Some(surface) = &self.surface {
                    surface.show();
                }
                self.state
                    .update(cx, |state, _| state.diagnostics.test_host = Some(host));
            }
            Err(_) => self.finish(Outcome::Failed(PlaybackError::VideoOutput), cx),
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        self.finish(
            Outcome::Failed(PlaybackError::Runtime(
                crate::playback::runtime::RuntimeProblem::Unsupported,
            )),
            cx,
        );
    }

    fn place(&mut self, window: &Window) {
        let size = window.viewport_size();
        let rect = physical_rect(
            f32::from(size.width),
            f32::from(size.height),
            window.scale_factor(),
            window.is_fullscreen(),
        );
        #[cfg(any(windows, target_os = "macos"))]
        if self.rect != Some(rect)
            && let Some(surface) = &self.surface
            && surface
                .set_bounds(panorama_mpv::PhysicalRect {
                    x: rect.x,
                    y: rect.y,
                    width: rect.width,
                    height: rect.height,
                })
                .is_ok()
        {
            self.rect = Some(rect);
        }
    }

    fn heard(&mut self, event: HostEvent, cx: &mut Context<Self>) {
        let shown = (self.model.status, self.model.picture_on_screen());
        self.model.apply(event);
        if let Some(outcome) = outcome(&self.model) {
            self.finish(outcome, cx);
        } else if shown != (self.model.status, self.model.picture_on_screen()) {
            cx.notify();
        }
    }

    fn finish(&mut self, outcome: Outcome, cx: &mut Context<Self>) {
        let shell = self.shell.clone();
        // The shell may be what is drawing this now.
        cx.defer(move |cx| {
            let _ = shell.update(cx, |shell, cx| shell.end_playback_test(outcome, cx));
        });
    }
}

impl Render for PlaybackTest {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.mount(window, cx);
        self.place(window);
        let theme = Theme::default();
        let keyboard =
            (self.shell.upgrade()).is_some_and(|shell| shell.read(cx).keyboard_navigation);
        let picture = self.model.picture_on_screen();
        let band = top_inset(
            f32::from(window.viewport_size().height),
            window.is_fullscreen(),
        );
        div()
            .absolute()
            .inset_0()
            .text_color(theme.ink)
            .when(!picture, |root| root.bg(theme.player_canvas))
            .when(band > 0.0, |root| {
                root.child(div().w_full().h(px(band)).bg(theme.player_canvas))
            })
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::XL)
                    .px(space::XXL)
                    .py(space::LG)
                    .bg(theme.canvas)
                    .child(
                        div()
                            .min_w_0()
                            .child(div().heading().child("Test Playback"))
                            .child(
                                div()
                                    .mt(space::XS)
                                    .body()
                                    .text_color(theme.ink_muted)
                                    .child(if picture {
                                        "You should see a moving pattern and hear a steady tone."
                                    } else {
                                        "Opening the clip…"
                                    }),
                            ),
                    )
                    .child(
                        Button::glass("stop-playback-test", "Stop")
                            .aria_label("Stop test playback")
                            .focus(&self.focus, keyboard)
                            .on_click(
                                cx.listener(|test, _, _, cx| test.finish(Outcome::Stopped, cx)),
                            ),
                    ),
            )
    }
}

impl AppShell {
    /// Plays the test clip over the current page, unless something is already open above it.
    pub(crate) fn start_playback_test(&mut self, output: PlaybackSettings, cx: &mut Context<Self>) {
        if self.test.is_some() || self.state.read(cx).closing {
            return;
        }
        let (shell, state) = (cx.weak_entity(), self.state.clone());
        self.test = Some(cx.new(|cx| PlaybackTest::new(shell, state, output, cx)));
        cx.notify();
    }

    pub(crate) fn stop_playback_test(&mut self, cx: &mut Context<Self>) {
        self.end_playback_test(Outcome::Stopped, cx);
    }

    fn end_playback_test(&mut self, outcome: Outcome, cx: &mut Context<Self>) {
        // Its window surface goes with it; the player keeps what it needs until it has closed.
        if self.test.take().is_none() {
            return;
        }
        self.state.update(cx, |state, cx| {
            state.diagnostics.test_result = Some(outcome);
            if let (Some(host), Some(services)) =
                (state.diagnostics.test_host.take(), &state.services)
            {
                services.runtime.spawn(host.close());
            }
            cx.notify();
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use panorama_mpv::PlayerEvent;

    #[test]
    fn a_collision_never_overwrites_or_deletes_an_existing_file() {
        let clip = Clip::write().unwrap();
        std::fs::write(&clip.0, b"existing").unwrap();
        assert!(matches!(
            Clip::write_at(clip.0.clone()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists
        ));
        assert_eq!(std::fs::read(&clip.0).unwrap(), b"existing");
    }

    #[test]
    fn the_clip_is_deleted_with_its_player() {
        let clip = Clip::write().unwrap();
        let path = clip.0.clone();
        assert_eq!(std::fs::read(&path).unwrap(), CLIP);
        drop(clip);
        assert!(!path.exists());
    }

    #[test]
    fn a_finished_clip_counts_only_with_a_picture() {
        let mut model = PlaybackModel::new(String::new(), SourceRef::default());
        for event in [
            HostEvent::Resolving,
            HostEvent::Loading,
            HostEvent::Mpv(PlayerEvent::TimePos(Some(0.0))),
        ] {
            model.apply(event);
        }
        assert_eq!(outcome(&model), None);
        let mut blind = model.clone();
        blind.apply(HostEvent::Mpv(PlayerEvent::EofReached(true)));
        assert_eq!(outcome(&blind), Some(Outcome::NoPicture));
        model.apply(HostEvent::Mpv(PlayerEvent::PlaybackRestart));
        model.apply(HostEvent::Mpv(PlayerEvent::EofReached(true)));
        assert_eq!(outcome(&model), Some(Outcome::Played));
        model.apply(HostEvent::Failed(PlaybackError::Decode));
        assert_eq!(
            outcome(&model),
            Some(Outcome::Failed(PlaybackError::Decode))
        );
    }

    #[test]
    fn the_clip_has_no_other_source_to_move_to() {
        assert!(selection().groups.is_empty());
        assert!(selection().selected().is_none());
    }
}
