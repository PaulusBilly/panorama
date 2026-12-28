//! Rolling into the next episode: offered near the end, then counted down once it has ended.
use super::*;
use crate::a11y::Spoken;
use crate::theme::space;
use crate::{
    button::Button,
    playback::launch::Pick,
    playback::model::Status,
    theme::{Theme, Typography},
};
use gpui::{Div, div, prelude::*, px, relative};
use panorama_core::addons::Episode;
use std::time::Duration;

/// How long the countdown runs after the episode ends.
const COUNTDOWN: Duration = Duration::from_secs(10);
/// Shorter videos are not offered early, so a brief episode is not covered for its whole length.
const OFFER_FROM_SECS: f64 = 120.0;
/// Episodes started on their own, with no input since, before the next one waits to be asked
/// for; as Nuvio, so a sleeping viewer doesn't stream all night on the shared account.
const ASK_AFTER: u8 = 3;
/// How long "Still watching?" waits before the player closes.
const ASK_FOR: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum UpNext {
    #[default]
    Hidden,
    Offered,
    Counting(Instant),
    /// "Still watching?" in place of the countdown, since when.
    Asking(Instant),
    /// Cancelled, until the viewer seeks back out of the closing stretch.
    Dismissed,
}

/// Episodes that started on their own with no input since.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Streak {
    count: u8,
    /// When the last of them started.
    at: Option<Instant>,
}

impl Streak {
    /// The countdown started the next episode; `input` is the viewer's last.
    fn autoplayed(&mut self, input: Instant, now: Instant) {
        self.count = match self.at {
            Some(at) if input <= at => self.count.saturating_add(1),
            _ => 1,
        };
        self.at = Some(now);
    }

    /// Whether to ask before starting another.
    fn ask(self, input: Instant) -> bool {
        self.count >= ASK_AFTER && self.at.is_some_and(|at| input <= at)
    }
}

impl UpNext {
    /// `left` is the time remaining of a video `length` long.
    fn advance(
        self,
        left: Option<f64>,
        length: Option<f64>,
        ended: bool,
        now: Instant,
        controls: crate::playback::controls::Controls,
        reading: bool,
    ) -> Self {
        if !controls.autoplay {
            return Self::Hidden;
        }
        let closing = left.zip(length).is_some_and(|(left, length)| {
            length >= OFFER_FROM_SECS && left <= f64::from(controls.popup_seconds).min(length / 2.)
        });
        match self {
            Self::Dismissed if ended || closing => self,
            // An open panel is someone choosing, so the count starts over once it closes.
            Self::Counting(_) | Self::Asking(_) if ended && !reading => self,
            _ if ended && reading => Self::Offered,
            _ if ended => Self::Counting(now),
            _ if closing => Self::Offered,
            _ => Self::Hidden,
        }
    }

    fn seconds_left(self, now: Instant) -> Option<u64> {
        match self {
            Self::Counting(since) | Self::Asking(since) => {
                let length = if let Self::Asking(_) = self {
                    ASK_FOR
                } else {
                    COUNTDOWN
                };
                let left = length.saturating_sub(now.saturating_duration_since(since));
                Some(left.as_secs_f32().ceil() as u64)
            }
            _ => None,
        }
    }
}

impl Player {
    /// Keep the card in step with the playhead; the countdown runs out into the next episode.
    pub(super) fn advance_up_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ui.loaded || self.next.is_none() || !self.up_next_allowed(cx) {
            self.up_next = UpNext::Hidden;
            return;
        }
        let now = Instant::now();
        let (time, duration) = (self.model.time, self.model.duration);
        let left = time.zip(duration).map(|(time, duration)| duration - time);
        let ended = self.model.status == Status::Ended;
        let was = self.up_next;
        let reading = self.panels.active().is_some();
        self.up_next = self
            .up_next
            .advance(left, duration, ended, now, self.controls, reading);
        if was == UpNext::Hidden && self.up_next != UpNext::Hidden {
            self.prefetch_next(cx);
        }
        if let UpNext::Counting(since) = self.up_next
            && !matches!(was, UpNext::Counting(_))
            && self.streak.ask(self.chrome.last_input())
        {
            self.up_next = UpNext::Asking(since);
        }
        if let UpNext::Counting(_) | UpNext::Asking(_) = self.up_next {
            if self.up_next.seconds_left(now) == Some(0) {
                cx.on_next_frame(window, |player, window, cx| {
                    if player.model.status != Status::Ended || !player.on_screen(cx) {
                        return;
                    }
                    match player.up_next {
                        UpNext::Counting(_) => {
                            player
                                .streak
                                .autoplayed(player.chrome.last_input(), Instant::now());
                            player.play_next(cx);
                        }
                        UpNext::Asking(_) => player.close(window, cx),
                        _ => {}
                    }
                });
            } else {
                cx.on_next_frame(window, |_, _, cx| cx.notify());
            }
        }
    }

    /// Look up the next episode's sources while the card shows, and open the one its play will
    /// start with.
    fn prefetch_next(&self, cx: &mut Context<Self>) {
        let (Some(next), Some(selection)) = (&self.next, self.selection(cx)) else {
            return;
        };
        let id = next.id.clone();
        let pick = self.next_pick();
        self.state.update(cx, |state, cx| {
            state.prefetch_episode(selection.film.kind, &id, cx);
            state.preload_episode(&selection.film, &id, pick, cx);
        });
    }

    /// The release that plays now, which a switch or a fallback may have moved since the film
    /// opened.
    fn next_pick(&self) -> Pick {
        crate::party::copies::release_group(&self.groups, self.model.source)
            .map_or_else(Default::default, Pick::Binge)
    }

    /// The card speaks for the end: counting down, or asking whether anyone watches.
    pub(super) fn counting_down(&self) -> bool {
        matches!(self.up_next, UpNext::Counting(_) | UpNext::Asking(_))
    }

    pub(super) fn play_next(&mut self, cx: &mut Context<Self>) {
        if !self.up_next_allowed(cx) {
            return;
        }
        let Some(selection) = self.selection(cx) else {
            return;
        };
        let Some(next) = self.next.take() else {
            return;
        };
        let pick = self.next_pick();
        self.restart(cx);
        self.state.update(cx, |state, cx| {
            state.launch(selection.film, next.id, None, pick, cx)
        });
    }

    /// Close what plays so the next launch's selection mounts in this same player. The party
    /// stays: the next film's announcement replaces this one's.
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        self.release(cx);
        self.party_ui.ask = None;
        self.up_next = UpNext::Hidden;
        self.next = None;
        self.episode_line = None;
        // The next episode's sources are placed on their own, not after these.
        self.groups = Arc::default();
        self.pending_source = None;
        self.late_subtitles = None;
        self.ui.subs.withdraw();
        self.match_hold = false;
        self.subtitle_match = None;
        self.subtitle_wait = None;
        self.subtitles_expected = 0;
        self.model.apply(HostEvent::Resolving);
        cx.notify();
    }

    /// "Keep watching": someone is there, so the count starts over.
    fn keep_watching(&mut self, cx: &mut Context<Self>) {
        self.streak = Streak::default();
        self.play_next(cx);
    }

    pub(super) fn dismiss_up_next(&mut self, cx: &mut Context<Self>) {
        self.up_next = UpNext::Dismissed;
        cx.notify();
    }

    pub(super) fn up_next_card(
        &self,
        theme: Theme,
        keyboard: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let shown = matches!(
            self.up_next,
            UpNext::Offered | UpNext::Counting(_) | UpNext::Asking(_)
        ) && self.up_next_allowed(cx);
        let next = self.next.as_ref().filter(|_| shown)?;
        let asking = matches!(self.up_next, UpNext::Asking(_));
        let heading = match (asking, self.up_next.seconds_left(Instant::now())) {
            (true, Some(seconds)) => format!("Still watching? Closing in {seconds}"),
            (false, Some(seconds)) => format!("Next episode in {seconds}"),
            _ => "Next episode".to_owned(),
        };
        // Said once: a count read out every second would talk over everything else.
        let spoken = match self.up_next {
            UpNext::Asking(_) => "Still watching? The player closes by itself soon.".to_owned(),
            UpNext::Counting(_) => {
                format!("Next episode starts by itself soon: {}", episode_line(next))
            }
            _ => format!("Next episode: {}", episode_line(next)),
        };
        let (play, stop) = if asking {
            ("Keep watching", "Close")
        } else {
            ("Play now", "Cancel")
        };
        Some(
            div()
                .absolute()
                .right(space::LG)
                .bottom(px(super::skip::OVER_CONTROLS))
                .w(px(320.0))
                .p(space::LG)
                .bg(theme.surface)
                .occlude()
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("player-up-next")
                        .announced(spoken)
                        .label()
                        .text_color(theme.ink_muted)
                        .child(heading),
                )
                .child(
                    div()
                        .prose()
                        .mt(space::SM)
                        .text_color(theme.ink)
                        .line_height(relative(1.3))
                        .line_clamp(2)
                        .child(episode_line(next)),
                )
                .child(
                    div()
                        .mt(space::LG)
                        .flex()
                        .gap(space::SM)
                        .child(
                            Button::primary("up-next-play", play)
                                .compact()
                                .focus(&self.focus.up_next_play, keyboard)
                                .on_click(cx.listener(move |player, _, _, cx| {
                                    if asking {
                                        player.keep_watching(cx);
                                    } else {
                                        player.play_next(cx);
                                    }
                                })),
                        )
                        .child(
                            Button::glass("up-next-cancel", stop)
                                .compact()
                                .focus(&self.focus.up_next_stop, keyboard)
                                .on_click(cx.listener(move |player, _, window, cx| {
                                    if asking {
                                        player.close(window, cx);
                                    } else {
                                        player.dismiss_up_next(cx);
                                    }
                                })),
                        ),
                ),
        )
    }
}

/// How the player names an episode.
pub(crate) fn episode_line(episode: &Episode) -> String {
    // Its season and number would be made up.
    if !episode.numbered {
        return episode.title.clone();
    }
    format!(
        "{}  •  {}",
        crate::film_display::episode_code(episode.season, episode.number),
        episode.title
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Option<f64> = Some(3000.0);

    #[test]
    fn a_video_the_addon_did_not_number_goes_by_its_title() {
        let show = crate::fixtures::details("tmdb:200").unwrap();
        let mut episode = show.episodes[0].clone();
        assert!(episode_line(&episode).starts_with("S1, E1  •  "));
        episode.numbered = false;
        assert_eq!(episode_line(&episode), episode.title);
    }

    #[test]
    fn the_card_follows_the_closing_stretch_and_the_end() {
        let now = Instant::now();
        let at = |state: UpNext, left| {
            state.advance(Some(left), LONG, false, now, Default::default(), false)
        };
        assert_eq!(at(UpNext::Hidden, 60.0), UpNext::Hidden);
        assert_eq!(at(UpNext::Hidden, 30.0), UpNext::Offered);
        assert_eq!(at(UpNext::Offered, 60.0), UpNext::Hidden, "seeked back");
        let counting =
            UpNext::Offered.advance(Some(0.0), LONG, true, now, Default::default(), false);
        assert_eq!(counting, UpNext::Counting(now));
        assert_eq!(
            counting.advance(
                Some(0.0),
                LONG,
                true,
                now + COUNTDOWN,
                Default::default(),
                false
            ),
            counting,
            "the countdown keeps its start"
        );
        assert_eq!(at(counting, 900.0), UpNext::Hidden, "replayed");
    }

    #[test]
    fn the_configured_popup_lead_time_never_forces_autoplay() {
        let now = Instant::now();
        let mut controls = crate::playback::controls::Controls {
            popup_seconds: 15,
            ..Default::default()
        };
        let at = |left, ended, controls| {
            UpNext::Hidden.advance(Some(left), LONG, ended, now, controls, false)
        };
        assert_eq!(at(16., false, controls), UpNext::Hidden);
        assert_eq!(at(15., false, controls), UpNext::Offered);
        controls.autoplay = false;
        assert_eq!(at(15., false, controls), UpNext::Hidden);
        assert_eq!(at(0., true, controls), UpNext::Hidden);
    }

    #[test]
    fn a_cancel_holds_until_the_viewer_seeks_out_of_the_end() {
        let now = Instant::now();
        let dismissed = UpNext::Dismissed;
        assert_eq!(
            dismissed.advance(Some(0.0), LONG, true, now, Default::default(), false),
            dismissed
        );
        assert_eq!(
            dismissed.advance(Some(10.0), LONG, false, now, Default::default(), false),
            dismissed
        );
        assert_eq!(
            dismissed.advance(Some(600.0), LONG, false, now, Default::default(), false),
            UpNext::Hidden
        );
    }

    #[test]
    fn an_open_panel_holds_the_countdown() {
        let now = Instant::now();
        let ended = |state: UpNext, reading| {
            state.advance(Some(0.0), LONG, true, now, Default::default(), reading)
        };
        let counting = UpNext::Counting(now - Duration::from_secs(8));
        assert_eq!(ended(counting, true), UpNext::Offered);
        assert_eq!(
            ended(UpNext::Offered, false),
            UpNext::Counting(now),
            "closing it gives the whole count again"
        );
        assert_eq!(ended(UpNext::Dismissed, true), UpNext::Dismissed);
    }

    #[test]
    fn a_short_video_is_not_offered_early() {
        let now = Instant::now();
        let brief = UpNext::Hidden.advance(
            Some(20.0),
            Some(60.0),
            false,
            now,
            Default::default(),
            false,
        );
        assert_eq!(brief, UpNext::Hidden);
    }

    #[test]
    fn the_countdown_reads_whole_seconds_down_to_zero() {
        let now = Instant::now();
        let counting = UpNext::Counting(now);
        assert_eq!(counting.seconds_left(now), Some(10));
        assert_eq!(
            counting.seconds_left(now + Duration::from_millis(9_500)),
            Some(1)
        );
        assert_eq!(counting.seconds_left(now + COUNTDOWN), Some(0));
        assert_eq!(UpNext::Offered.seconds_left(now), None);
    }

    #[test]
    fn three_unattended_episodes_ask_before_a_fourth() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut streak = Streak::default();
        let input = start;
        for episode in 1..=3 {
            assert!(!streak.ask(input), "asked before episode {episode}");
            streak.autoplayed(input, at(episode * 1000));
        }
        assert!(streak.ask(input));
        // Any input since the last start means someone is there.
        assert!(!streak.ask(at(3500)));
        streak.autoplayed(at(3500), at(4000));
        assert!(!streak.ask(at(3500)), "input restarts the count");
    }

    #[test]
    fn asking_holds_at_the_end_and_waits_a_minute() {
        let now = Instant::now();
        let asking = UpNext::Asking(now);
        assert_eq!(
            asking.advance(Some(0.0), LONG, true, now, Default::default(), false),
            asking
        );
        assert_eq!(asking.seconds_left(now), Some(60));
        assert_eq!(asking.seconds_left(now + ASK_FOR), Some(0));
    }
}
