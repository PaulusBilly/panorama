//! What a change to the player leads to outside it: the play starts, the video surface and the
//! party keep up, the next episode is offered and timers are set. Drawing does none of this.
//!
//! [`Player::follow`] runs after each `cx.notify()` of the player and before the frame that shows
//! it. The app state, the shell and the playback host all reach the player through that same
//! notify, so a change from any of them ends up here.
use super::{chrome, panel::PanelId, *};
use crate::playback::model::Status;

impl Player {
    /// Whether the shell shows this player.
    pub(super) fn on_screen(&self, cx: &gpui::App) -> bool {
        let shell = self.shell.upgrade();
        shell.is_some_and(|shell| shell.read(cx).is_current(self.entry))
    }

    /// Brings everything outside the player in step with it. Each part does nothing when nothing
    /// changed, or this would run again without end.
    pub(super) fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.on_screen(cx) {
            return;
        }
        self.ui_settled = self.debug_ui_settled(Instant::now());
        self.mount(window, cx);
        self.sync_party(cx);
        // Another app draws the film and the controls.
        if self.external.is_some() {
            return;
        }
        self.sync_skips(cx);
        self.advance_up_next(window, cx);
        self.follow_skip(Instant::now(), cx);
        self.sync_surface(window, cx);
        self.apply_debug_ui(window, cx);
        let now = Instant::now();
        self.shown = self.chrome_shown(now, window);
        self.sync_pointer(self.shown, window, cx);
        self.schedule_chrome_wake(now, cx);
        self.schedule_clock_wake(cx);
    }

    /// Which parts of the chrome show at `now`.
    pub(super) fn chrome_shown(&mut self, now: Instant, window: &Window) -> chrome::Shown {
        let status = self.model.status;
        self.chrome.shown(
            now,
            chrome::Inputs {
                ready: status == Status::Ready,
                controls_ready: matches!(status, Status::Ready | Status::Buffering),
                initial_preparing: self.model.initial_preparing(),
                keyboard_focus: chrome::keyboard_focus(
                    self.keyboard_active,
                    self.focus.chrome_focused(window),
                ),
                panel_open: self.panels.active().is_some(),
                paused: self.model.paused,
                dragging: self.scrub.dragging() || self.volume_drag,
            },
        )
    }

    fn schedule_clock_wake(&mut self, cx: &mut Context<Self>) {
        if !self.controls.show_clock || !self.shown.bottom || !self.model.paused || self.background
        {
            self.clock_wake = None;
        } else if self.clock_wake.is_none() {
            let ms = 60_000 - chrono::Utc::now().timestamp_millis().rem_euclid(60_000);
            self.clock_wake = Some(cx.spawn(async move |entity, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(ms as u64))
                    .await;
                let _ = entity.update(cx, |player, cx| {
                    player.clock_wake = None;
                    cx.notify();
                });
            }));
        }
    }

    /// Wake once when the auto-hide timer runs out; moves only push the deadline.
    fn schedule_chrome_wake(&mut self, now: Instant, cx: &mut Context<Self>) {
        let Some(left) = self.chrome.deadline(now) else {
            return;
        };
        if self.chrome_wake.is_some() {
            return;
        }
        self.chrome_wake = Some(cx.spawn(async move |entity, cx| {
            cx.background_executor().timer(left).await;
            let _ = entity.update(cx, |player, cx| {
                player.chrome_wake = None;
                cx.notify();
            });
        }));
    }

    /// Whether a capture still waits for something only another frame can measure.
    pub(super) fn debug_ui_waits(&self) -> bool {
        (self.args.open_panel.is_some() || self.args.fullscreen) && !self.ui_settled
    }

    /// Whether capture flags and the animations they start have finished.
    fn debug_ui_settled(&self, now: Instant) -> bool {
        let requested = self.args.open_panel.is_some() || self.args.fullscreen;
        !requested
            || (self.debug_ui_applied
                && (self.args.open_panel.is_none()
                    || (self.panels.active().is_some()
                        && !self.panel_motion.moving(now, self.reduced)))
                && (self.args.open_panel != Some(PanelId::Settings) || self.ui.discord.is_some())
                && (matches!(
                    self.args.open_control.as_deref(),
                    None | Some("scroll" | "appearance" | "confirm")
                ) || self.ui.edit.is_some()
                    || (self.ui.select.is_some() && self.measures.popup.get().is_some()))
                && (!self.args.fullscreen || self.fullscreen))
    }

    /// Apply the capture flags once the chrome has been measured.
    fn apply_debug_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.debug_ui_applied
            || !matches!(
                self.model.status,
                Status::Ready
                    | Status::Buffering
                    | Status::Ended
                    | Status::NoPeers
                    | Status::Error(_)
            )
            || self.measures.root.get().size.width <= gpui::px(0.0)
            || (matches!(self.model.status, Status::Ready | Status::Buffering)
                && self.measures.pill.get().is_none())
        {
            return;
        }
        self.debug_ui_applied = true;
        if let Some(panel) = self.args.open_panel {
            self.show_panel(panel, window, cx);
        }
        match self.args.open_control.as_deref() {
            Some("edit") => self.begin_edit(
                crate::playback::subtitle_prefs::Field::TextOpacity,
                window,
                cx,
            ),
            Some(control @ ("color" | "appearance")) => {
                self.ui.subs.tab = super::subtitles::Tab::Settings;
                self.tab_motion = crate::transition::Tween::fixed(2.0);
                if control == "color" {
                    self.open_color(window, cx);
                }
            }
            Some("tracks") => {
                self.ui.subs.tab = super::subtitles::Tab::Variants;
                self.tab_motion = crate::transition::Tween::fixed(1.0);
            }
            Some("select") => self.toggle_select(super::prefs_ui::SelectId::Device, cx),
            Some("scroll") => self.scrolls
                [self.args.open_panel.unwrap_or(PanelId::Settings) as usize]
                .scroll_to_bottom(),
            // The first copy that needs asking about, as a press on its row would.
            Some("confirm") => {
                let key = self
                    .panel_content(PanelId::Sources, cx)
                    .and_then(|content| {
                        let uncertain = content.sections.get(1)?;
                        Some(uncertain.rows.iter().find(|row| !row.disabled)?.key)
                    });
                if let Some(key) = key {
                    self.select_row(key, window, cx);
                }
            }
            _ => {}
        }
        if self.args.fullscreen {
            self.toggle_fullscreen(window, cx);
        }
    }
}
