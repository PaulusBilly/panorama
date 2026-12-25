//! The system's media controls: the keyboard's play/pause and next keys, Windows' media
//! overlay and macOS' Now Playing. A press comes back as a [`Press`] for the player to route
//! like its own buttons, so a watch party hears it; mpv's own controls are off
//! (`media-controls=no`) because they would pause mpv behind the party's back.
use futures::channel::mpsc::UnboundedSender;

/// A media button the system pressed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Press {
    Play,
    Pause,
    Toggle,
    Next,
    /// To this many seconds in.
    Seek(f64),
}

/// What the system shows as playing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NowPlaying {
    pub title: String,
    /// The episode, for a series.
    pub subtitle: Option<String>,
    pub playing: bool,
    /// Seconds in.
    pub position: f64,
    pub duration: Option<f64>,
    /// Whether a next episode can be asked for.
    pub can_next: bool,
    /// The film's picture, at an `https` address the system loads itself.
    pub artwork: Option<String>,
}

impl NowPlaying {
    /// Whether `self` differs from what the system was last told by more than the clock moving
    /// on: position only counts when it jumped, so playing along sends nothing.
    pub fn differs(&self, shown: &NowPlaying, shown_for: std::time::Duration) -> bool {
        let expected = if shown.playing {
            shown.position + shown_for.as_secs_f64()
        } else {
            shown.position
        };
        self.title != shown.title
            || self.subtitle != shown.subtitle
            || self.playing != shown.playing
            || self.duration != shown.duration
            || self.can_next != shown.can_next
            || self.artwork != shown.artwork
            || (self.position - expected).abs() > 2.0
    }
}

/// The controls for one window, given back to the system when dropped.
pub struct MediaSession {
    session: platform::Session,
}

impl MediaSession {
    /// Takes the media controls for `window`; `None` when the system offers none. Presses are
    /// sent to `presses`.
    pub fn new(window: &gpui::Window, presses: UnboundedSender<Press>) -> Option<Self> {
        match platform::Session::new(window, presses) {
            Ok(session) => Some(Self { session }),
            Err(error) => {
                crate::debug::log(format!("media controls unavailable: {error}"));
                None
            }
        }
    }

    pub fn show(&mut self, now: &NowPlaying) {
        if let Err(error) = self.session.show(now) {
            crate::debug::log(format!("media controls not updated: {error}"));
        }
    }
}

#[cfg(windows)]
#[path = "media_session/windows.rs"]
mod platform;

#[cfg(target_os = "macos")]
#[path = "media_session/macos.rs"]
mod platform;

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    pub struct Session;

    impl Session {
        pub fn new(
            _: &gpui::Window,
            _: futures::channel::mpsc::UnboundedSender<super::Press>,
        ) -> Result<Self, String> {
            Err("not supported here".into())
        }

        pub fn show(&mut self, _: &super::NowPlaying) -> Result<(), String> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn playing_along_sends_nothing_but_a_jump_or_a_pause_does() {
        let shown = NowPlaying {
            title: "Film".into(),
            playing: true,
            position: 10.0,
            duration: Some(100.0),
            ..Default::default()
        };
        let along = NowPlaying {
            position: 15.0,
            ..shown.clone()
        };
        assert!(!along.differs(&shown, Duration::from_secs(5)));
        let jumped = NowPlaying {
            position: 60.0,
            ..shown.clone()
        };
        assert!(jumped.differs(&shown, Duration::from_secs(5)));
        let paused = NowPlaying {
            playing: false,
            ..along
        };
        assert!(paused.differs(&shown, Duration::from_secs(5)));
        let pictured = NowPlaying {
            artwork: Some("https://art.test/film.jpg".into()),
            position: 15.0,
            ..shown.clone()
        };
        assert!(pictured.differs(&shown, Duration::from_secs(5)));
        let still = NowPlaying {
            playing: false,
            ..shown.clone()
        };
        let still_later = still.clone();
        assert!(!still_later.differs(&still, Duration::from_secs(30)));
    }
}
