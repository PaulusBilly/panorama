//! The system's media controls while a film plays: what they show, and their presses routed
//! like the player's own buttons.
use super::Player;
use crate::{
    media_session::{MediaSession, NowPlaying, Press},
    playback::host::Command,
};
use futures::StreamExt;
use gpui::{Context, Window};
use panorama_core::addons::FilmDetails;
use std::time::Instant;

#[derive(Default)]
pub(super) struct Media {
    session: Option<MediaSession>,
    shown: Option<(NowPlaying, Instant)>,
    /// Kept to keep listening; dropping it stops.
    _presses: Option<gpui::Task<()>>,
}

impl Player {
    /// Takes the media controls for this film.
    pub(super) fn open_media(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (sender, mut presses) = futures::channel::mpsc::unbounded();
        let Some(session) = MediaSession::new(window, sender) else {
            return;
        };
        self.media = Media {
            session: Some(session),
            shown: None,
            _presses: Some(cx.spawn(async move |this, cx| {
                while let Some(press) = presses.next().await {
                    if this
                        .update(cx, |player, cx| player.media_press(press, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })),
        };
        self.sync_media(cx);
    }

    pub(super) fn close_media(&mut self) {
        self.media = Media::default();
    }

    /// Tells the system what plays, when that changed by more than the clock moving on.
    pub(super) fn sync_media(&mut self, cx: &gpui::App) {
        // A party friend goes where the host goes, so Next would do nothing.
        let can_next = self.next.is_some() && self.up_next_allowed(cx);
        let artwork = (self.state.read(cx).playback.selection.as_ref())
            .filter(|selection| selection.film.id == self.id)
            .and_then(|selection| artwork(&selection.film));
        let Some(session) = self.media.session.as_mut() else {
            return;
        };
        let now = NowPlaying {
            title: self.model.title.clone(),
            subtitle: self.episode_line.clone(),
            playing: !self.model.paused,
            position: self.model.time.unwrap_or(0.0),
            duration: self.model.duration,
            can_next,
            artwork,
        };
        if self
            .media
            .shown
            .as_ref()
            .is_some_and(|(shown, at)| !now.differs(shown, at.elapsed()))
        {
            return;
        }
        session.show(&now);
        self.media.shown = Some((now, Instant::now()));
    }

    fn media_press(&mut self, press: Press, cx: &mut Context<Self>) {
        match press {
            Press::Toggle => self.toggle_pause(cx),
            Press::Play if self.model.paused => self.toggle_pause(cx),
            Press::Pause if !self.model.paused => self.toggle_pause(cx),
            Press::Next => self.play_next(cx),
            Press::Seek(seconds) => {
                if let Some(seconds) = seek_to(seconds, self.model.duration) {
                    self.seek_target = Some(seconds);
                    self.send(Command::Seek(seconds), cx);
                    cx.notify();
                }
            }
            Press::Play | Press::Pause => {}
        }
    }
}

/// The poster, else the background. The system fetches it, so only over `https`.
fn artwork(film: &FilmDetails) -> Option<String> {
    [&film.poster, &film.background]
        .into_iter()
        .flatten()
        .find(|url| url.scheme() == "https")
        .map(|url| url.as_str().to_owned())
}

/// Where a seek the system asked for lands. Before the length is known there is nowhere to go.
fn seek_to(seconds: f64, duration: Option<f64>) -> Option<f64> {
    let duration = duration.filter(|duration| duration.is_finite() && *duration > 0.0)?;
    seconds.is_finite().then(|| seconds.clamp(0.0, duration))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_seek_stays_inside_the_film() {
        assert_eq!(seek_to(42.0, Some(100.0)), Some(42.0));
        assert_eq!(seek_to(900.0, Some(100.0)), Some(100.0));
        assert_eq!(seek_to(-1.0, Some(100.0)), Some(0.0));
        for (seconds, duration) in [(1.0, None), (1.0, Some(0.0)), (f64::NAN, Some(9.0))] {
            assert_eq!(seek_to(seconds, duration), None);
        }
    }

    #[test]
    fn the_system_gets_the_first_picture_it_can_load_safely() {
        let mut film = crate::fixtures::details(crate::fixtures::SHOW).expect("a fixture");
        film.poster = Some("http://art.test/poster.jpg".parse().unwrap());
        film.background = Some("https://art.test/back.jpg".parse().unwrap());
        assert_eq!(artwork(&film).as_deref(), Some("https://art.test/back.jpg"));
        film.background = None;
        assert_eq!(artwork(&film), None);
    }
}
