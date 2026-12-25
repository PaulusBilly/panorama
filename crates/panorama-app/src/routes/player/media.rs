//! The system's media controls while a film plays: what they show, and their presses routed
//! like the player's own buttons.
use super::Player;
use crate::media_session::{MediaSession, NowPlaying, Press};
use futures::StreamExt;
use gpui::{Context, Window};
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
            Press::Play | Press::Pause => {}
        }
    }
}
