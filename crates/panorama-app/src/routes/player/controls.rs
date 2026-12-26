//! The top bar (close, volume, fullscreen) and the bottom bar (title, panels, seek).
use super::{
    Player,
    measure::probe,
    panel::PanelId,
    range::{self, RangeId},
    range_view::RangeView,
    time,
    widgets::{Button, Control, Fill, focus_theme, pill, ring, tabular},
};
use crate::a11y::Spoken;
use crate::assets::Weighted;
use crate::theme::space;
use crate::theme::{Theme, Typography, focus_ring};
use gpui::{
    Context, Div, FontWeight, Window, div, linear_color_stop, linear_gradient, prelude::*, px,
};

/// The macOS title-bar row the video runs under; the top bar starts below it so the
/// close button clears the traffic lights and the drag strip covers only the gradient.
const TRAFFIC_LIGHTS_ROW: f32 = 28.0;

fn traffic_lights(window: &Window) -> bool {
    cfg!(target_os = "macos") && !window.is_fullscreen()
}

/// Space above the top bar's controls, and their height.
const TOP_BAR_INSET: f32 = 16.0;
const TOP_CONTROL: f32 = 40.0;

/// Play or pause, which shows only while it has focus.
const PLAY_SIZE: f32 = 28.0;

/// Below this window width the volume range hides (`max-[540px]:hidden`).
const VOLUME_HIDDEN_AT: f32 = 540.0;

impl Player {
    /// Where the top bar's controls end, from the top of the window.
    pub(super) fn top_controls_bottom(&self, window: &Window) -> f32 {
        self.video_top(window)
            + TOP_BAR_INSET
            + TRAFFIC_LIGHTS_ROW * f32::from(traffic_lights(window))
            + TOP_CONTROL
    }

    pub(super) fn top_bar(
        &self,
        theme: Theme,
        keyboard: bool,
        fade: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let close = self.icon_button(
            Button {
                control: Control::Close,
                id: "player-close",
                label: "Close",
                icon: "player-x.svg",
                size: TOP_CONTROL,
                icon_size: 20.0,
                fill: Fill::Pill,
                on: false,
                disabled: false,
            },
            theme,
            keyboard,
            window,
            cx,
            |player, window, cx| player.close(window, cx),
        );
        let mut bar = div()
            .absolute()
            .left_0()
            .right_0()
            // Below the caption band, so minimise, maximise and close never cover the controls.
            .top(px(self.video_top(window)))
            .px(space::LG)
            // design-system: clears the traffic lights when the window shows them
            .pt(px(
                TOP_BAR_INSET + TRAFFIC_LIGHTS_ROW * f32::from(traffic_lights(window))
            ))
            .pb(space::X3L)
            .opacity(fade)
            .bg(linear_gradient(
                180.0,
                linear_color_stop(theme.player_canvas.opacity(0.7), 0.0),
                linear_color_stop(theme.player_canvas.opacity(0.0), 1.0),
            ))
            .flex()
            .items_center()
            .justify_between()
            .gap(space::MD)
            .child(close);
        if matches!(
            self.model.status,
            crate::playback::model::Status::Ready | crate::playback::model::Status::Buffering
        ) {
            bar = bar.child(self.top_right(theme, keyboard, window, cx));
        }
        bar
    }

    fn top_right(
        &self,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let muted = self.model.shown_muted();
        let wide = f32::from(window.viewport_size().width) > VOLUME_HIDDEN_AT;
        let mute = self.icon_button(
            Button {
                control: Control::Mute,
                id: "player-mute",
                label: if muted { "Unmute" } else { "Mute" },
                icon: if muted {
                    "volume-off.svg"
                } else {
                    "volume-2.svg"
                },
                size: 36.0,
                icon_size: 20.0,
                fill: Fill::None,
                on: muted,
                disabled: false,
            },
            theme,
            keyboard,
            window,
            cx,
            |player, _, cx| {
                let muted = !player.model.shown_muted();
                player.set_muted(muted, cx);
                cx.notify();
            },
        );
        let volume = if muted {
            0.0
        } else {
            f32::from(self.model.shown_volume()) / 100.0
        };
        let fullscreen = self.fullscreen;
        div()
            .flex()
            .items_center()
            .gap(space::SM)
            .child(
                pill(theme)
                    .flex()
                    .items_center()
                    .gap(space::XS)
                    .p(space::XXS)
                    .occlude()
                    .child(mute)
                    .when(wide, |pill| {
                        pill.child(div().w(px(96.0)).mr(space::SM).child(self.range(
                            RangeView {
                                id: RangeId::Volume,
                                label: "Volume",
                                played: volume,
                                buffered: volume,
                                disabled: false,
                                spoken: if muted {
                                    "Muted".into()
                                } else {
                                    format!("{}%", self.model.shown_volume())
                                },
                                // What a step starts from, muted or not.
                                value: (f64::from(self.model.shown_volume()), 100.0),
                            },
                            theme,
                            keyboard,
                            window,
                            cx,
                        )))
                    })
                    .child(ring(theme, 0.12)),
            )
            .child(div().occlude().rounded_full().child(self.icon_button(
                Button {
                    control: Control::Fullscreen,
                    id: "player-fullscreen",
                    label: if fullscreen {
                        "Exit fullscreen"
                    } else {
                        "Fullscreen"
                    },
                    icon: if fullscreen {
                        "minimize-player.svg"
                    } else {
                        "maximize-player.svg"
                    },
                    size: TOP_CONTROL,
                    icon_size: 20.0,
                    fill: if fullscreen { Fill::Active } else { Fill::Pill },
                    on: false,
                    disabled: false,
                },
                theme,
                keyboard,
                window,
                cx,
                |player, window, cx| player.toggle_fullscreen(window, cx),
            )))
    }

    fn trigger(
        &self,
        panel: PanelId,
        (id, label, icon, open_icon): (&'static str, &'static str, &'static str, &'static str),
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let open = self.panels.active() == Some(panel);
        self.icon_button(
            Button {
                control: Control::trigger(panel),
                id,
                label,
                icon: if open { open_icon } else { icon },
                size: 36.0,
                icon_size: 20.0,
                fill: Fill::None,
                on: open,
                disabled: false,
            },
            theme,
            keyboard,
            window,
            cx,
            move |player, window, cx| player.toggle_panel(panel, window, cx),
        )
    }

    fn play_button(
        &self,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let will_play = self.toggle_will_play(cx);
        let handle = &self.focus.controls[Control::Play as usize];
        if !handle.is_focused(window) {
            // Full size for a screen reader, where it shows once focused; the mouse has the video.
            let player = cx.entity().downgrade();
            return div()
                .absolute()
                .size(px(PLAY_SIZE))
                .child(crate::a11y::unseen(focus_ring(
                    div()
                        .id("player-play")
                        .role(gpui::Role::Button)
                        .aria_label(if will_play { "Play" } else { "Pause" })
                        .size(px(PLAY_SIZE))
                        .on_a11y_action(gpui::accesskit::Action::Click, move |_, _, cx| {
                            let _ = player.update(cx, |player, cx| {
                                player.chrome.activity(std::time::Instant::now());
                                player.toggle_pause(cx);
                            });
                        }),
                    handle,
                    focus_theme(theme),
                    true,
                    keyboard,
                    0.0,
                    window,
                )));
        }
        self.icon_button(
            Button {
                control: Control::Play,
                id: "player-play",
                label: if will_play { "Play" } else { "Pause" },
                icon: if will_play {
                    "player-play-filled.svg"
                } else {
                    "player-pause-filled.svg"
                },
                size: PLAY_SIZE,
                icon_size: 16.0,
                fill: Fill::None,
                on: false,
                disabled: false,
            },
            theme,
            keyboard,
            window,
            cx,
            |player, _, cx| player.toggle_pause(cx),
        )
    }

    pub(super) fn bottom_bar(
        &self,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let title = self.title(theme);
        let shown = self.scrub.shown(self.model.time.unwrap_or(0.0));
        let (played, buffered) =
            range::fractions(self.model.duration, shown, self.model.buffered_until);
        let label = |text: String| {
            div()
                .flex_shrink_0()
                .flex()
                .caption()
                .weight(FontWeight::MEDIUM)
                .font_features(tabular())
                .text_color(theme.ink.opacity(0.65))
                .children(text.chars().map(|character| {
                    div()
                        .flex_shrink_0()
                        .when(character.is_ascii_digit(), |digit| {
                            digit.w(px(7.0)).text_center()
                        })
                        .child(character.to_string())
                }))
        };
        let visible = self.shown.bottom;
        let triggers = pill(theme)
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(space::XXS)
            .p(space::XXS)
            .occlude()
            .child(probe(&self.measures, move |measures, bounds| {
                measures.pill.set(visible.then_some(bounds));
            }))
            .child(self.trigger(
                PanelId::Subtitles,
                (
                    "player-subtitles",
                    "Subtitles",
                    if self.ui.subs.showing(&self.model.shown_subtitles()) {
                        "badge-cc-filled.svg"
                    } else {
                        "badge-cc.svg"
                    },
                    "badge-cc-filled.svg",
                ),
                theme,
                keyboard,
                window,
                cx,
            ))
            .child(self.trigger(
                PanelId::Audio,
                (
                    "player-audio",
                    "Audio",
                    "playlist.svg",
                    "playlist-filled.svg",
                ),
                theme,
                keyboard,
                window,
                cx,
            ))
            .child(self.trigger(
                PanelId::Sources,
                (
                    "player-sources",
                    "Sources",
                    "list-details.svg",
                    "list-details-filled.svg",
                ),
                theme,
                keyboard,
                window,
                cx,
            ))
            .child(self.trigger(
                PanelId::Party,
                ("player-party", "Watch party", "users.svg", "users.svg"),
                theme,
                keyboard,
                window,
                cx,
            ))
            .child(self.trigger(
                PanelId::Settings,
                (
                    "player-settings",
                    "Playback settings",
                    "settings.svg",
                    "settings.svg",
                ),
                theme,
                keyboard,
                window,
                cx,
            ))
            .child(ring(theme, 0.12));
        let seek = pill(theme)
            .mt(space::MD)
            .h(px(36.0))
            .px(space::LG)
            .flex()
            .items_center()
            .gap(space::MD)
            .occlude()
            .child(probe(&self.measures, move |measures, bounds| {
                measures.seek_pill.set(visible.then_some(bounds));
            }))
            .child(self.play_button(theme, keyboard, window, cx))
            .child(label(time::format_time(shown)))
            .child(div().flex_1().min_w_0().child(self.range(
                RangeView {
                    id: RangeId::Seek,
                    label: "Playback position",
                    played,
                    buffered,
                    disabled: self.model.duration.is_none(),
                    spoken: time::spoken_position(shown, self.model.duration),
                    value: (shown, self.model.duration.unwrap_or(0.0)),
                },
                theme,
                keyboard,
                window,
                cx,
            )))
            .child(label(time::remaining(self.model.duration, shown)))
            .when(self.controls.show_clock, |bar| {
                let clock = chrono::Local::now().format("%H:%M").to_string();
                bar.child(label(clock.clone()).id("player-clock-time").spoken(clock))
            })
            .child(ring(theme, 0.12));
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .px(space::LG)
            .pb(space::LG)
            // design-system: the gradient's fade, above the controls it darkens behind
            .pt(px(80.0))
            .bg(linear_gradient(
                0.0,
                linear_color_stop(theme.player_canvas.opacity(0.8), 0.0),
                linear_color_stop(theme.player_canvas.opacity(0.0), 1.0),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::XL)
                    .child(title)
                    .child(triggers),
            )
            .child(seek)
    }
}

impl Player {
    fn title(&self, theme: Theme) -> gpui::AnyElement {
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("player-title")
                    .titled(self.model.title.clone(), 1)
                    .title()
                    .weight(FontWeight::MEDIUM)
                    .text_color(theme.ink)
                    .truncate()
                    .child(self.model.title.clone()),
            )
            .when_some(self.episode_line.clone(), |title, line| {
                title.child(
                    div()
                        .id("player-episode")
                        .spoken(line.clone())
                        .label()
                        .mt(space::XXS)
                        .text_color(theme.ink)
                        .truncate()
                        .child(line),
                )
            })
            .into_any_element()
    }
}
