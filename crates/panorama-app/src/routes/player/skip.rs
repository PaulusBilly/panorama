//! "Skip intro", "Skip recap" and "Skip credits", while the file's chapters say one plays, or
//! the timings other viewers sent in do.
use super::*;
use crate::{
    button::Button,
    playback::{
        chapters::{self, Timed},
        source::episode,
    },
};
use gpui::{Div, div, prelude::*, px};
use panorama_core::skip::SkipTitle;

/// A file this much longer or shorter than the last is another cut, with other timings.
const SAME_CUT: f64 = 5.0;

/// The timings found online for what plays.
#[derive(Default)]
pub(super) struct Online {
    /// The video they were asked for, and how long its file is.
    asked: Option<(String, f64)>,
    timed: Vec<Timed>,
    lookup: Option<Task<()>>,
}

impl Online {
    fn covers(&self, video_id: &str, duration: f64) -> bool {
        (self.asked.as_ref())
            .is_some_and(|(id, length)| id == video_id && (length - duration).abs() <= SAME_CUT)
    }

    /// Drops the last video's timings. The video counts as asked for only with a `lookup` to
    /// start, so one whose episode is named late is still looked up.
    fn begin<T>(&mut self, video_id: &str, duration: f64, lookup: Option<T>) -> Option<T> {
        *self = Self {
            asked: lookup.is_some().then(|| (video_id.to_owned(), duration)),
            ..Self::default()
        };
        lookup
    }
}

impl Player {
    /// Asks once for each video when its parts play, as soon as the file says how long it is: a
    /// timing only fits a file of the same length. Only for a title a catalog knows; a file from
    /// this computer or shared in a party is asked about nowhere.
    pub(super) fn sync_skips(&mut self, cx: &mut Context<Self>) {
        let Some(duration) = self.model.duration.filter(|length| *length > 0.0) else {
            return;
        };
        let own_file = self.args.play_file.is_some() || self.args.play_url.is_some();
        if !self.mounted || own_file || crate::party::share::is_shared(&self.id) {
            return;
        }
        let state = self.state.read(cx);
        let Some(selection) = (state.playback.selection.as_ref())
            .filter(|selection| selection.film.id == self.id)
            .filter(|selection| !self.online.covers(&selection.video_id, duration))
        else {
            return;
        };
        let film = &selection.film;
        let title = SkipTitle::of(film.kind, &film.id, &selection.video_id, episode(selection));
        let lookup = (state.services.as_ref())
            .filter(|services| services.skips.is_some())
            .zip(title);
        let video_id = selection.video_id.clone();
        let lookup = self.online.begin(&video_id, duration, lookup);
        let job = lookup.map(|(services, title)| services.skips(title, duration));
        // Another video replaces this task, so a late answer never reaches it.
        self.online.lookup = job.map(|mut job| {
            cx.spawn(async move |player, cx| {
                let found = (&mut job.0).await.unwrap_or_default();
                let _ = player.update(cx, |player, cx| {
                    player.online.lookup = None;
                    player.online.timed = found.into_iter().map(Timed::from).collect();
                    cx.notify();
                });
            })
        });
    }

    pub(super) fn skip_button(&self, keyboard: bool, cx: &mut Context<Self>) -> Option<Div> {
        // The Up Next card speaks for the closing stretch.
        if matches!(
            self.up_next,
            up_next::UpNext::Offered | up_next::UpNext::Counting(_) | up_next::UpNext::Asking(_)
        ) {
            return None;
        }
        let (part, end) = chapters::skippable(
            &self.model.chapters,
            &self.online.timed,
            self.model.time?,
            self.model.duration,
        )?;
        Some(
            div()
                .absolute()
                .right(px(40.0))
                .bottom(px(120.0))
                .occlude()
                .child(
                    Button::glass("player-skip", part.label())
                        .focus(&self.focus.skip, keyboard)
                        .on_click(cx.listener(move |player, _, _, cx| {
                            player.seek_target = Some(end);
                            player.send(Command::Seek(end), cx);
                            cx.notify();
                        })),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timings_are_asked_for_again_for_another_video_or_another_cut() {
        let online = Online {
            asked: Some(("tt1:1:1".into(), 1400.0)),
            ..Default::default()
        };
        assert!(online.covers("tt1:1:1", 1400.4));
        assert!(!online.covers("tt1:1:2", 1400.0));
        assert!(!online.covers("tt1:1:1", 1490.0));
        assert!(!Online::default().covers("tt1:1:1", 1400.0));
    }

    #[test]
    fn a_video_counts_as_asked_only_once_a_lookup_starts() {
        let mut online = Online {
            asked: Some(("tt1:1:1".into(), 1400.0)),
            ..Default::default()
        };
        assert_eq!(online.begin("tt1:1:2", 1400.0, None::<()>), None);
        assert!(!online.covers("tt1:1:1", 1400.0));
        assert!(!online.covers("tt1:1:2", 1400.0));
        assert_eq!(online.begin("tt1:1:2", 1400.0, Some(())), Some(()));
        assert!(online.covers("tt1:1:2", 1400.0));
    }
}
