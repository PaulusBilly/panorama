use super::{measure::probe, panel::PanelId, range::RangeId, *};
use crate::a11y::Spoken;
use crate::theme::space;
use crate::{
    playback::model::Status,
    theme::{
        Theme,
        motion::{DURATION_FAST, EASE_DEFAULT, EASE_EDITORIAL},
    },
};
use gpui::{Render, div, prelude::*, px};

impl Render for Player {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (active, theme, reduced, keyboard) = self
            .shell
            .upgrade()
            .map(|shell| {
                let shell = shell.read(cx);
                (
                    shell.is_current(self.entry),
                    shell.theme,
                    shell.reduced_motion,
                    shell.keyboard_navigation,
                )
            })
            .unwrap_or((false, Theme::default(), true, false));
        if !active {
            return div();
        }
        self.reduced = reduced;
        if let Some(status) = self.external {
            use crate::{
                playback::external::Status,
                theme::{Typography, focus_ring},
            };
            let message = match status {
                Status::Opening => "Opening VLC…",
                Status::Playing => "Playing in VLC",
                Status::Failed => "Couldn’t open this video in VLC. Check that VLC is installed.",
                Status::Finished => "Playback ended",
            };
            let ring_window = &*window;
            let button = |id: &'static str, focus: &gpui::FocusHandle| {
                let button = div()
                    .id(id)
                    .role(gpui::Role::Button)
                    .aria_label(id)
                    .cursor_pointer()
                    .rounded_full()
                    .px(space::LG)
                    .py(space::SM)
                    .bg(theme.glass)
                    .hover(|b| b.bg(theme.glass_hover))
                    .child(id);
                let radius = crate::ui::pill::HEIGHT / 2.0;
                focus_ring(button, focus, theme, true, keyboard, radius, ring_window)
            };
            return div()
                .size_full()
                .bg(theme.canvas)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(space::LG)
                .text_color(theme.ink)
                .child(
                    div()
                        .id("external-status")
                        .announced(message)
                        .heading()
                        .child(message),
                )
                .child(
                    div()
                        .flex()
                        .gap(space::MD)
                        .child(
                            button("Play in Panorama", &self.focus.retry).on_click(cx.listener(
                                |player, _, window, cx| {
                                    player.release_focus(window, cx);
                                    player.use_internal = true;
                                    player.events = None;
                                    player.external = None;
                                    player.mounted = false;
                                    player.send(Command::Stop, cx);
                                    cx.notify();
                                },
                            )),
                        )
                        .child(button("Back to details", &self.focus.back).on_click(
                            cx.listener(|player, _, window, cx| player.close(window, cx)),
                        )),
                );
        }
        self.measures.pill.set(None);
        self.measures.seek_pill.set(None);
        let now = Instant::now();
        let preparing = self.model.initial_preparing();
        let fixture_canvas = self.args.fixtures
            && self.args.play_file.is_none()
            && self.args.play_url.is_none()
            && !self.args.play_torrent;
        let status = self.model.status;
        // Focus can move with no change to the player, so what shows is read again here.
        let shown = self.chrome_shown(now, window);
        self.shown = shown;
        self.chrome_fade.retarget(
            if shown.top { 1.0 } else { 0.0 },
            DURATION_FAST,
            Some(EASE_DEFAULT),
            now,
        );
        let fade = self.chrome_fade.value(now, reduced);
        crate::window_controls::set_opacity(window, fade);
        self.move_skip(shown.bottom, now);
        self.sync_emphasis(window, now);
        let animated = preparing
            || matches!(status, Status::Preparing(_) | Status::Buffering)
            || (status == Status::Ready && self.party_waiting(cx).is_some());
        if (!self.background && !reduced && animated)
            || self.motion.iter().any(|motion| motion.moving(now, reduced))
            || self.emphasis.iter().any(|tween| tween.moving(now, reduced))
            || self.chrome_fade.moving(now, reduced)
            || self.offer.moving(now, reduced)
            || self.panel_motion.moving(now, reduced)
            || self.tab_motion.moving(now, reduced)
            || self.flash_moving(now)
            || self.party_toast_moving(now)
            || self.debug_ui_waits()
        {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            window.request_animation_frame();
        }
        if self.args.open_control.as_deref() == Some("scroll") && self.debug_ui_applied {
            let page = match self.args.open_panel.unwrap_or(PanelId::Settings) {
                PanelId::Party => super::party_view::PARTY_SCROLL,
                panel => panel as usize,
            };
            self.scrolls[page].scroll_to_bottom();
        }
        let panel = self.panel_surface(theme, keyboard, window, cx);
        let popups = self.popups(theme, cx);
        let cue = self.cue_overlay();
        let band = self.video_top(window);
        let controls = matches!(status, Status::Ready | Status::Buffering);
        let top_visible = shown.top || fade > 0.001;
        // Hidden controls stay within reach of the keyboard and a screen reader, under the video.
        let hidden_top = (!preparing && !top_visible)
            .then(|| self.top_bar(theme, keyboard, 0.0, window, cx))
            .map(crate::a11y::unseen);
        let hidden_bottom = (!preparing && controls && !shown.bottom)
            .then(|| self.bottom_bar(theme, keyboard, window, cx))
            .map(crate::a11y::unseen);
        div()
            .relative()
            .size_full()
            .text_color(theme.ink)
            .when(fixture_canvas || !self.model.picture_on_screen(), |root| {
                root.bg(theme.player_canvas)
            })
            // The video starts below the window controls; this keeps the strip above it solid.
            .when(band > 0.0, |root| {
                root.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .h(px(band))
                        .bg(theme.player_canvas),
                )
            })
            .child(self.input_layer(cx))
            .child(probe(&self.measures, |measures, bounds| {
                measures.root.set(bounds)
            }))
            .children(hidden_top)
            .children(hidden_bottom)
            .child(
                div()
                    .id("player-video")
                    .absolute()
                    .inset_0()
                    .on_click(cx.listener(|player, _, _, cx| {
                        if matches!(player.model.status, Status::Ready | Status::Buffering)
                            && !player.panels.swallows_click()
                        {
                            player.toggle_pause(cx);
                        }
                    })),
            )
            .when(preparing, |root| {
                root.child(
                    div()
                        .id("player-initial-preparing")
                        .absolute()
                        .inset_0()
                        .bg(theme.player_canvas)
                        .flex()
                        .items_center()
                        .justify_center()
                        .announced("Preparing playback. Press Escape to go back.")
                        .child(
                            div()
                                .relative()
                                .child(crate::cascade_loader::render(
                                    now.duration_since(self.launched).as_secs_f32(),
                                    reduced,
                                    theme.ink,
                                    1.0,
                                ))
                                .children(self.preparing_text(theme)),
                        ),
                )
            })
            .when(!preparing, |root| {
                let notice = self.source_notice(theme, keyboard, window, cx);
                let root = root
                    .when_some(cue, |root, cue| root.child(cue))
                    .child(self.overlays(theme, reduced, keyboard, cx))
                    .children(self.up_next_card(theme, keyboard, cx))
                    .when_some(self.pause_flash(theme, reduced, now), |root, flash| {
                        root.child(flash)
                    })
                    .when_some(notice, |root, notice| root.child(notice))
                    .when_some(self.party_toast(theme, reduced, now), |root, toast| {
                        root.child(toast)
                    });
                let root = if top_visible {
                    root.child(self.top_bar(theme, keyboard, fade, window, cx))
                } else {
                    root
                };
                let root = if shown.bottom {
                    root.child(self.bottom_bar(theme, keyboard, window, cx))
                } else {
                    root
                };
                // Over the bar's gradient, which would dim it.
                root.children(self.skip_button(theme, keyboard, window, cx))
            })
            .when_some(panel, |root, panel| root.child(panel))
            .when_some(popups, |root, popups| root.child(popups))
    }
}

impl Player {
    fn sync_emphasis(&mut self, window: &Window, now: Instant) {
        for id in [RangeId::Volume, RangeId::Seek] {
            let (handle, disabled, dragging, forced) = match id {
                RangeId::Volume => (&self.focus.volume, false, self.volume_drag, false),
                RangeId::Seek => (
                    &self.focus.seek,
                    self.model.duration.is_none(),
                    self.scrub.dragging(),
                    self.args.hover_seek,
                ),
            };
            let on = !disabled
                && (self.hovered[id as usize] || handle.is_focused(window) || dragging || forced);
            self.emphasis[id as usize].retarget(
                if on { 1.0 } else { 0.0 },
                DURATION_FAST,
                Some(EASE_EDITORIAL),
                now,
            );
        }
    }
}
