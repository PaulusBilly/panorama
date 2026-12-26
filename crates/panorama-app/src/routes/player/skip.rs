//! "Skip intro", "Skip recap" and "Skip credits", while the file's chapters say one plays, or
//! the timings other viewers sent in do. Each is offered for a few seconds, then again whenever
//! the controls show.
use super::{
    widgets::{Control, focus_theme, pill, ring},
    *,
};
use crate::{
    playback::{
        chapters::{self, Part, Timed},
        source::episode,
    },
    theme::{Theme, Typography, focus_ring, motion::*, space},
};
use gpui::{Div, MouseButton, div, prelude::*, px};
use panorama_core::skip::SkipTitle;
use std::time::Duration;

/// How long the button stays by itself once its part starts.
const STAYS: Duration = Duration::from_secs(8);
/// It comes back this long after a click that moved nothing, such as one the party's host has to
/// make.
const REFUSED: Duration = Duration::from_secs(3);
const HEIGHT: f32 = 40.0;
/// From the window's bottom edge to a card or button over the controls: their two rows, the
/// space around them, and one more.
pub(super) const OVER_CONTROLS: f32 = 120.0;
/// The same while the controls are away.
const ALONE: f32 = space::px(space::XL);
/// How far it rises as it arrives.
const RISE: f32 = 8.0;

/// The part on offer, and how its button comes and goes.
pub(super) struct Offer {
    part: Option<(Part, f64)>,
    /// Whether `part` still plays; its button may outlive it by a fade.
    playing: bool,
    since: Instant,
    clicked: Option<Instant>,
    fade: Tween,
    /// 1 over the controls, 0 in the corner they left.
    lift: Tween,
    wake: Option<Task<()>>,
}

impl Default for Offer {
    fn default() -> Self {
        Self {
            part: None,
            playing: false,
            since: Instant::now(),
            clicked: None,
            fade: Tween::fixed(0.0),
            lift: Tween::fixed(0.0),
            wake: None,
        }
    }
}

impl Offer {
    /// What plays now; a part that starts, or starts again, is offered afresh.
    fn play(&mut self, part: Option<(Part, f64)>, now: Instant) {
        let same = self.playing && self.part.map(|(part, _)| part) == part.map(|(part, _)| part);
        self.playing = part.is_some();
        if part.is_some() {
            self.part = part;
        }
        if !same {
            (self.since, self.clicked, self.wake) = (now, None, None);
        }
    }

    fn wanted(&self, now: Instant, controls: bool) -> bool {
        let clicked = (self.clicked).is_some_and(|at| now.saturating_duration_since(at) < REFUSED);
        self.playing && !clicked && (controls || self.left(now).is_some())
    }

    /// How much longer it stays by itself.
    fn left(&self, now: Instant) -> Option<Duration> {
        STAYS
            .checked_sub(now.saturating_duration_since(self.since))
            .filter(|left| self.playing && !left.is_zero())
    }

    pub(super) fn moving(&self, now: Instant, reduced: bool) -> bool {
        self.fade.moving(now, reduced) || self.lift.moving(now, reduced)
    }
}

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
        if !self.controls.skip_button
            || !self.mounted
            || own_file
            || crate::party::share::is_shared(&self.id)
        {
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

    /// The part that can be skipped now. The Up Next card speaks for the closing stretch.
    fn skippable(&self) -> Option<(Part, f64)> {
        let up_next = matches!(
            self.up_next,
            up_next::UpNext::Offered | up_next::UpNext::Counting(_) | up_next::UpNext::Asking(_)
        );
        if !self.controls.skip_button || up_next {
            return None;
        }
        chapters::skippable(
            &self.model.chapters,
            &self.online.timed,
            self.model.time?,
            self.model.duration,
        )
    }

    /// Notes the part playing, and wakes the player when its button has stayed long enough.
    pub(super) fn follow_skip(&mut self, now: Instant, cx: &mut Context<Self>) {
        let part = self.skippable();
        self.offer.play(part, now);
        let Some(left) = self.offer.left(now).filter(|_| self.offer.wake.is_none()) else {
            return;
        };
        self.offer.wake = Some(cx.spawn(async move |player, cx| {
            cx.background_executor().timer(left).await;
            let _ = player.update(cx, |_, cx| cx.notify());
        }));
    }

    /// Sends the button in or out, and over the controls or into their corner.
    pub(super) fn move_skip(&mut self, controls: bool, now: Instant) {
        // An open panel lies where the button would be.
        let wanted = self.offer.wanted(now, controls) && self.panels.active().is_none();
        let gone = self.offer.fade.value(now, self.reduced) < 0.001;
        let (duration, easing) = if wanted {
            (DURATION_STANDARD, EASE_ENTER)
        } else {
            (DURATION_FAST, EASE_EXIT)
        };
        let to = |on: bool| if on { 1.0 } else { 0.0 };
        self.offer
            .fade
            .retarget(to(wanted), duration, Some(easing), now);
        if gone {
            self.offer.lift = Tween::fixed(to(controls));
        } else {
            let lift = &mut self.offer.lift;
            lift.retarget(to(controls), DURATION_STANDARD, Some(EASE_MOVE), now);
        }
    }

    pub(super) fn skip_button(
        &self,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (now, reduced) = (Instant::now(), self.reduced);
        let (part, end) = self.offer.part?;
        let fade = self.offer.fade.value(now, reduced);
        if fade < 0.001 {
            return None;
        }
        let leaving = self.offer.fade.target == 0.0;
        let motion = self.motion[Control::Skip as usize];
        let lift = self.offer.lift.value(now, reduced);
        let bottom = ALONE + (OVER_CONTROLS - ALONE) * lift - RISE * (1.0 - fade);
        let button = pill(theme)
            .id("player-skip")
            .role(gpui::Role::Button)
            .aria_label(part.label())
            .h(px(HEIGHT))
            .px(space::XL)
            .flex()
            .items_center()
            .label()
            .text_color(theme.ink)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .bg(theme.ink.opacity(0.1 * motion.hover.value(now, reduced))),
            )
            .child(part.label())
            .child(ring(theme, 0.12))
            .when(!leaving, |button| {
                button
                    .cursor_pointer()
                    .on_hover(cx.listener(|player, over, _, cx| {
                        player.retarget_control(Control::Skip, Some(*over), None);
                        cx.notify();
                    }))
                    // The video under it would take the press for its own.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |player, _, _, cx| {
                        player.offer.clicked = Some(Instant::now());
                        player.seek_target = Some(end);
                        player.send(Command::Seek(end), cx);
                        cx.notify();
                    }))
            });
        Some(
            div()
                .absolute()
                .right(space::LG)
                .bottom(px(bottom))
                .opacity(fade)
                .occlude()
                .child(focus_ring(
                    button,
                    &self.focus.controls[Control::Skip as usize],
                    focus_theme(theme),
                    !leaving,
                    keyboard,
                    0.0,
                    window,
                )),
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
    fn a_part_is_offered_for_a_while_then_only_with_the_controls() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let intro = Some((Part::Intro, 90.0));
        let mut offer = Offer::default();
        assert!(!offer.wanted(start, true), "nothing plays");
        offer.play(intro, start);
        offer.play(intro, at(5));
        assert!(offer.wanted(at(7), false), "a tick doesn't start it over");
        assert!(!offer.wanted(at(8), false));
        assert!(offer.wanted(at(20), true));

        offer.clicked = Some(at(20));
        assert!(!offer.wanted(at(21), true), "a click takes it away at once");
        assert!(
            offer.wanted(at(24), true),
            "it moved nothing, so it is back"
        );

        offer.play(None, at(90));
        assert!(!offer.wanted(at(90), true));
        assert_eq!(offer.part, intro, "the label stays while it fades out");
        offer.play(intro, at(200));
        assert!(offer.wanted(at(201), false), "back at the intro");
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
