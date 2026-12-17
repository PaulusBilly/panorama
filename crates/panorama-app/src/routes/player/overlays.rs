use super::{panel::PanelId, widgets::focus_theme, *};
use crate::theme::space;
use crate::{
    playback::model::{Stage, Status},
    theme::{Theme, Typography, focus_ring},
};
use gpui::{Div, FocusHandle, Stateful, Transformation, div, prelude::*, px, svg};

/// How long the connection stays down before another source is offered.
pub(super) const OFFER_ANOTHER_AFTER: std::time::Duration = std::time::Duration::from_secs(30);

/// The loading text once a source has gone long without a first frame and nothing else is left
/// to try automatically.
const SLOW_LABEL: &str = "Taking longer than usual";
const SLOW_HINT: &str = "Keep waiting, or choose another source in Sources.";
const NO_PEERS_HEADING: &str = "No one is sharing this torrent right now.";
const NO_PEERS_BODY: &str =
    "It may start if a peer comes online. You can keep waiting or choose another source.";

/// The centre pause mark settles in over this long, then stays for as long as the film is paused.
const FLASH_IN: std::time::Duration = std::time::Duration::from_millis(180);
/// On resume the pause mark crossfades to the play mark over this long...
const FLASH_SWAP: std::time::Duration = std::time::Duration::from_millis(150);
/// ...which holds until this point...
const FLASH_HOLD: std::time::Duration = std::time::Duration::from_millis(500);
/// ...then swells and fades out, fully gone at this point.
const FLASH_OUT: std::time::Duration = std::time::Duration::from_millis(700);

impl Player {
    /// Whether the centre mark still needs frames: entering after a pause, or anywhere in the
    /// resume crossfade, hold and exit.
    pub(super) fn flash_moving(&self, now: Instant) -> bool {
        self.flash.is_some_and(|(play, at)| {
            now.duration_since(at) < if play { FLASH_OUT } else { FLASH_IN }
        })
    }

    /// The centre play/pause mark. Pausing settles a pause disc in and keeps it there while the
    /// film stays paused; resuming crossfades it to a play mark that holds, then swells as it
    /// fades. Reduced motion skips the scale and fades. Never takes clicks; the video layer below
    /// handles them.
    pub(super) fn pause_flash(&self, theme: Theme, reduced: bool, now: Instant) -> Option<Div> {
        let (play, at) = self.flash?;
        let elapsed = now.duration_since(at);
        let ease_out = |t: f32| 1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3);
        let ratio = |from: std::time::Duration, to: std::time::Duration| {
            (elapsed.saturating_sub(from).as_secs_f32() / (to - from).as_secs_f32()).clamp(0.0, 1.0)
        };
        // (disc opacity, disc size, how far the icon has turned from pause to play)
        let (opacity, size, swap) = if play {
            if elapsed >= FLASH_OUT {
                return None;
            }
            let out = ease_out(ratio(FLASH_HOLD, FLASH_OUT));
            let swap = ease_out(ratio(std::time::Duration::ZERO, FLASH_SWAP));
            if reduced {
                (1.0, 72.0, 1.0)
            } else {
                (1.0 - out, 72.0 + 12.0 * out, swap)
            }
        } else {
            // A resume from outside the toggle (a new source, the end of the film) clears the mark;
            // the short grace covers the host confirming the pause a frame or two late.
            if !self.model.paused && elapsed >= FLASH_IN {
                return None;
            }
            let enter = ease_out(ratio(std::time::Duration::ZERO, FLASH_IN));
            if reduced {
                (1.0, 72.0, 0.0)
            } else {
                (enter, 64.0 + 8.0 * enter, 0.0)
            }
        };
        let icon = |path: &'static str, opacity: f32| {
            svg()
                .absolute()
                .path(path)
                .size(px(size * 0.4))
                .opacity(opacity)
                .text_color(theme.ink)
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .relative()
                        .size(px(size))
                        .rounded_full()
                        .bg(theme.player_canvas.opacity(0.35))
                        .opacity(opacity)
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(swap < 1.0, |disc| {
                            disc.child(icon("player-pause-sharp.svg", 1.0 - swap))
                        })
                        .when(swap > 0.0, |disc| {
                            disc.child(icon("player-play-sharp.svg", swap))
                        }),
                ),
        )
    }

    pub(super) fn overlays(
        &mut self,
        theme: Theme,
        reduced: bool,
        keyboard: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let center = div()
            .absolute()
            .inset_0()
            .px(px(20.0))
            .flex()
            .items_center()
            .justify_center();
        match self.model.status {
            Status::Buffering if self.model.reconnecting => {
                center.child(self.reconnecting(theme, reduced, keyboard, window, cx))
            }
            Status::Preparing(_) | Status::Buffering if self.model.slow => {
                let caption = self.loading_caption().unwrap_or_else(|| SLOW_HINT.into());
                center.child(self.buffering_pill(SLOW_LABEL.into(), Some(caption), theme, reduced))
            }
            Status::Preparing(_) | Status::Buffering => {
                let caption = self.loading_caption();
                let label = if self.model.status == Status::Buffering {
                    self.health.buffering_label()
                } else if self.model.falling_back {
                    "Trying another source".into()
                } else if self.model.finding_peers() {
                    "Finding peers".into()
                } else if matches!(self.model.status, Status::Preparing(Stage::LoadingVideo)) {
                    "Loading video".into()
                } else {
                    "Resolving source".into()
                };
                center.child(self.buffering_pill(label, caption, theme, reduced))
            }
            Status::Ready => match self.party_waiting(cx) {
                Some(waiting) => center.child(self.buffering_pill(waiting, None, theme, reduced)),
                None => div(),
            },
            Status::NoPeers => center.bg(theme.player_canvas.opacity(0.75)).child(
                div()
                    .id("player-no-peers")
                    .max_w(px(512.0))
                    .text_center()
                    .role(gpui::Role::Alert)
                    .aria_label(NO_PEERS_HEADING)
                    .child(div().heading().child(NO_PEERS_HEADING))
                    .child(
                        div()
                            .prose()
                            .mt(space::SM)
                            .text_color(theme.ink.opacity(0.8))
                            .child(NO_PEERS_BODY),
                    )
                    .child(self.no_peers_buttons(theme, keyboard, window, cx)),
            ),
            Status::Error(PlaybackError::ChooseCopy)
                if self.panels.active() == Some(PanelId::Sources) =>
            {
                div()
            }
            Status::Error(error) => center.bg(theme.player_canvas.opacity(0.75)).child(
                div()
                    .id("player-error")
                    .max_w(px(512.0))
                    .text_center()
                    .role(gpui::Role::Alert)
                    .child(div().heading().child(error.message()))
                    .when(error == PlaybackError::ChooseCopy, |column| {
                        column.child(
                            div()
                                .prose()
                                .mt(space::SM)
                                .text_color(theme.ink.opacity(0.8))
                                .child(self.choose_text(cx)),
                        )
                    })
                    .child(self.buttons(false, theme, keyboard, window, cx)),
            ),
            // The Up Next card speaks for the end while it counts down.
            Status::Ended if self.counting_down() => div(),
            Status::Ended => center.bg(theme.player_canvas.opacity(0.7)).child(
                div()
                    .text_center()
                    .child(div().title().child("Playback ended"))
                    .child(self.buttons(true, theme, keyboard, window, cx)),
            ),
            _ => div(),
        }
    }

    /// The connection to the source dropped mid-film. The film waits where it stopped while
    /// the link is asked for again; once that has gone on a while, another source is offered.
    fn reconnecting(
        &self,
        theme: Theme,
        reduced: bool,
        keyboard: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let pill = self.buffering_pill(
            "Reconnecting".into(),
            Some("Lost the connection to the source. Playback resumes on its own.".into()),
            theme,
            reduced,
        );
        let long = (self.reconnect.as_ref())
            .is_some_and(|(since, _)| since.elapsed() >= OFFER_ANOTHER_AFTER);
        div()
            .flex()
            .flex_col()
            .items_center()
            .child(pill)
            .when(long, |column| {
                column.child(div().mt(space::LG).child(self.text_button(
                    ("Choose another source", false, &self.focus.retry),
                    theme,
                    keyboard,
                    window,
                    |player, window, cx| player.show_panel(PanelId::Sources, window, cx),
                    cx,
                )))
            })
    }

    /// What a guest with no copy to play can do about it.
    fn choose_text(&mut self, cx: &Context<Self>) -> &'static str {
        let available = self
            .panel_content(PanelId::Sources, cx)
            .is_some_and(|content| content.rows().any(|row| !row.disabled));
        if available {
            "We couldn’t verify an exact match. You’ll stay in the party while you choose."
        } else {
            "Your addons have no compatible copies. You can stay in the party or go back to details."
        }
    }

    /// The spinner pill: this player loading or buffering, or the party waiting for someone.
    fn buffering_pill(
        &self,
        label: String,
        caption: Option<String>,
        theme: Theme,
        reduced: bool,
    ) -> Stateful<Div> {
        div()
            .id("player-buffering")
            .prose()
            .flex()
            .items_center()
            .gap(space::MD)
            .py(space::MD)
            .px(px(20.0))
            .bg(theme.player_canvas.opacity(0.75))
            .role(gpui::Role::Status)
            .aria_label(match &caption {
                Some(caption) => format!("{label}, {caption}"),
                None => label.clone(),
            })
            .child(
                svg()
                    .path("player-loader-2.svg")
                    .size(px(22.0))
                    .text_color(theme.ink)
                    .when(!reduced, |icon| {
                        icon.with_transformation(Transformation::rotate(gpui::radians(
                            self.launched.elapsed().as_secs_f32() * std::f32::consts::TAU,
                        )))
                    }),
            )
            .child(div().child(label).when_some(caption, |column, caption| {
                column.child(
                    div()
                        .caption()
                        .text_color(theme.ink.opacity(0.65))
                        .child(caption),
                )
            }))
    }

    fn text_button(
        &self,
        (label, primary, handle): (&'static str, bool, &FocusHandle),
        theme: Theme,
        keyboard: bool,
        window: &Window,
        on_click: impl Fn(&mut Player, &mut Window, &mut Context<Player>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        focus_ring(
            div()
                .id(label)
                .role(gpui::Role::Button)
                .aria_label(label)
                .min_h(px(44.0))
                .px(px(20.0))
                .border_1()
                .text_size(px(14.0))
                .border_color(theme.ink.opacity(if primary { 1.0 } else { 0.6 }))
                .when(primary, |button| {
                    button.bg(theme.ink).text_color(theme.player_canvas)
                })
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_click(cx.listener(move |player, _, window, cx| on_click(player, window, cx)))
                .child(label),
            handle,
            focus_theme(theme),
            true,
            keyboard,
            0.0,
            window,
        )
    }

    fn loading_caption(&self) -> Option<String> {
        if !self.controls.loading_stats {
            return None;
        }
        if self.model.torrent.is_some() {
            self.model.torrent_caption()
        } else {
            self.health.loading_caption(self.model.cache_seconds)
        }
    }

    pub(super) fn preparing_text(&self, theme: Theme) -> Option<Div> {
        let caption = self.loading_caption();
        if self.model.torrent.is_none() && caption.is_none() && !self.model.slow {
            return None;
        }
        // A slow source keeps any peer or speed caption, which says why it is slow.
        let (label, caption) = if self.model.slow {
            (SLOW_LABEL, caption.or_else(|| Some(SLOW_HINT.into())))
        } else if self.model.finding_peers() {
            ("Finding peers", caption)
        } else {
            ("Loading video", caption)
        };
        Some(
            div()
                .absolute()
                .top(px(110.0))
                .left(px(-144.0))
                .w(px(480.0))
                .text_center()
                .child(div().prose().child(label))
                .when_some(caption, |text, caption| {
                    text.child(
                        div()
                            .caption()
                            .text_color(theme.ink.opacity(0.65))
                            .child(caption),
                    )
                }),
        )
    }

    fn no_peers_buttons(
        &self,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let choose = self.text_button(
            ("Choose another source", true, &self.focus.retry),
            theme,
            keyboard,
            window,
            |player, window, cx| player.show_panel(PanelId::Sources, window, cx),
            cx,
        );
        let wait = self.text_button(
            ("Keep waiting", false, &self.focus.back),
            theme,
            keyboard,
            window,
            |player, _, cx| player.send(Command::RetryTorrent, cx),
            cx,
        );
        div()
            .mt(space::XL)
            .flex()
            .flex_wrap()
            .justify_center()
            .gap(space::MD)
            .child(choose)
            .child(wait)
    }

    fn buttons(
        &self,
        ended: bool,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let first = if ended && self.next.is_some() && self.up_next_allowed(cx) {
            self.text_button(
                ("Next episode", true, &self.focus.retry),
                theme,
                keyboard,
                window,
                |player, _, cx| player.play_next(cx),
                cx,
            )
        } else if ended {
            self.text_button(
                ("Replay", true, &self.focus.retry),
                theme,
                keyboard,
                window,
                |player, _, cx| {
                    player.send(Command::Seek(0.0), cx);
                    player.send(Command::SetPaused(false), cx);
                },
                cx,
            )
        } else if self.choosing(cx) {
            self.text_button(
                ("Choose a copy", true, &self.focus.retry),
                theme,
                keyboard,
                window,
                |player, window, cx| player.show_panel(PanelId::Sources, window, cx),
                cx,
            )
        } else {
            self.text_button(
                ("Retry playback", true, &self.focus.retry),
                theme,
                keyboard,
                window,
                |player, _, cx| player.retry(cx),
                cx,
            )
        };
        let second = if ended || self.choosing(cx) {
            self.text_button(
                ("Back to details", false, &self.focus.back),
                theme,
                keyboard,
                window,
                |player, window, cx| player.close(window, cx),
                cx,
            )
        } else {
            self.text_button(
                ("Back to sources", false, &self.focus.back),
                theme,
                keyboard,
                window,
                |player, window, cx| player.show_panel(PanelId::Sources, window, cx),
                cx,
            )
        };
        div()
            .mt(space::XL)
            .flex()
            .flex_wrap()
            .justify_center()
            .gap(space::MD)
            .child(first)
            .child(second)
    }

    /// Warn when the source outpaces the connection, once playback has stalled.
    pub(super) fn heavy_notice(
        &self,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        if !self.health.too_heavy
            || self.dismissed == Some(self.model.source)
            || !matches!(self.model.status, Status::Ready | Status::Buffering)
        {
            return None;
        }
        let copy = self.health.heavy_copy()?;
        let sources = self.text_button(
            ("Sources", true, &self.focus.notice_sources),
            theme,
            keyboard,
            window,
            |player, window, cx| player.show_panel(PanelId::Sources, window, cx),
            cx,
        );
        let dismiss = self.text_button(
            ("Dismiss", false, &self.focus.notice_dismiss),
            theme,
            keyboard,
            window,
            |player, _, cx| {
                player.dismissed = Some(player.model.source);
                cx.notify();
            },
            cx,
        );
        Some(
            div()
                .id("player-heavy-notice")
                .role(gpui::Role::Status)
                .absolute()
                .left_0()
                .right_0()
                .top(px(self.video_top(window) + 80.0))
                .px(px(20.0))
                .flex()
                .justify_center()
                .child(
                    div()
                        .occlude()
                        .max_w(px(672.0))
                        .prose()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x(px(20.0))
                        .gap_y(space::MD)
                        .bg(theme.player_canvas.opacity(0.85))
                        .px(px(20.0))
                        .py(space::LG)
                        .child(div().min_w(px(288.0)).flex_1().child(copy))
                        .child(div().flex().gap(space::MD).child(sources).child(dismiss)),
                ),
        )
    }
}
