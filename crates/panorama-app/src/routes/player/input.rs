//! Pointer, keyboard and panel actions of the player.
use super::edit::Target;
use super::{
    Player, SourcesCache,
    content::{self, Content, RowKey},
    keyboard::{self, FocusZone, KeyAction, PanelKey, Route, Shortcut},
    panel::{Change, PanelId, initial_row, next_row},
    panel_motion::{FALLBACK_BOTTOM, PILL_GAP},
    pointer,
    range::{KEY_STEP, RangeId},
    widgets::Control,
};
use crate::playback::host::Command;
use gpui::{
    Canvas, Context, DispatchPhase, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, Styled, Window,
    accesskit::{Action, ActionData},
    canvas,
};
use std::{rc::Rc, time::Instant};

impl Player {
    /// An invisible full-frame element that listens to the pointer wherever it is.
    pub(super) fn input_layer(&self, cx: &mut Context<Self>) -> Canvas<()> {
        let weak = cx.entity().downgrade();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let player = weak.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = player.update(cx, |player, cx| {
                            player.pointer_moved(event, window, cx);
                        });
                    }
                });
                let player = weak.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        let _ = player.update(cx, |player, cx| {
                            player.pointer_pressed(event.position, window, cx);
                        });
                    }
                });
                let player = weak.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        let _ = player.update(cx, |player, cx| player.pointer_released(cx));
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }

    fn pointer_moved(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let position = event.position;
        match self.pointer.on_move(position) {
            pointer::MoveAction::Wake => {
                self.keyboard_active = false;
                self.chrome.activity(Instant::now());
            }
            pointer::MoveAction::Rehide => self.rehide_pointer(window, cx),
            pointer::MoveAction::Ignore => {}
        }
        if (self.scrub.dragging() || self.volume_drag)
            && event.pressed_button != Some(MouseButton::Left)
        {
            // The release happened outside the window: end the drag like a release.
            self.pointer_released(cx);
        } else if self.scrub.dragging() {
            self.drag_to(RangeId::Seek, position, cx);
        } else if self.volume_drag {
            self.drag_to(RangeId::Volume, position, cx);
        } else if self.ui.color_drag.is_some() {
            if event.pressed_button == Some(MouseButton::Left) {
                self.picker_drag_to(position, cx);
            } else {
                self.ui.color_drag = None;
            }
        } else if !(self.shown.top || self.shown.bottom) {
            cx.notify();
        }
    }

    fn pointer_pressed(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keyboard_active = false;
        self.chrome.activity(Instant::now());
        let hit = |bounds: Option<gpui::Bounds<Pixels>>| {
            bounds.is_some_and(|bounds| bounds.contains(&position))
        };
        let on_popup = hit(self.measures.popup.get());
        if let Some(edit) = &self.ui.edit {
            // A press outside the field is a blur: it commits.
            let inside = match edit.target {
                Target::Field(_) => hit(self.measures.edit.get()),
                Target::Hex => on_popup || hit(self.measures.color_row.get()),
            };
            if !inside {
                self.commit_edit(window, cx);
            }
        }
        if let Some(open) = self.ui.select
            && !on_popup
        {
            self.ui.select = None;
            if hit(self.measures.selects[open.id.index()].get()) {
                self.ui.select_pressed_closed = Some(open.id);
            }
        }
        let outside = self.panels.active().is_some()
            && !on_popup
            && self
                .measures
                .surface
                .get()
                .is_none_or(|surface| !surface.contains(&position));
        if let Some(change) = self.panels.press(outside) {
            self.apply_change(change, window, cx);
        }
    }

    fn pointer_released(&mut self, cx: &mut Context<Self>) {
        // The trigger's click is dispatched during this same event; forget the press after it.
        let weak = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |player, _| {
                player.panels.release_press();
                player.ui.select_pressed_closed = None;
            });
        });
        self.volume_drag = false;
        self.ui.color_drag = None;
        if self.scrub.dragging() {
            self.commit_scrub(cx);
        }
    }

    /// A press on a range: focus it and start dragging from the pointer.
    pub(super) fn range_press(
        &mut self,
        id: RangeId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match id {
            RangeId::Volume => {
                window.focus(&self.focus.volume, cx);
                self.volume_drag = true;
            }
            RangeId::Seek => {
                window.focus(&self.focus.seek, cx);
                if self.model.duration.is_none() {
                    return;
                }
                self.scrub.begin(0.0, self.model.duration);
            }
        }
        self.drag_to(id, position, cx);
    }

    fn drag_to(&mut self, id: RangeId, position: Point<Pixels>, cx: &mut Context<Self>) {
        let bounds = self.measures.ranges[id as usize].get();
        let fraction = id.look().fraction_at(
            f32::from(position.x - bounds.left()),
            f32::from(bounds.size.width),
        );
        match id {
            RangeId::Volume => self.set_volume((fraction * 100.0).round() as u8, cx),
            RangeId::Seek => {
                if let Some(duration) = self.model.duration {
                    self.scrub
                        .preview(f64::from(fraction) * duration, Some(duration));
                }
            }
        }
        cx.notify();
    }

    fn set_volume(&mut self, volume: u8, cx: &mut Context<Self>) {
        let volume = volume.min(100);
        if volume != self.model.shown_volume() {
            self.model.ask_volume(volume);
            self.send(Command::SetVolume(volume), cx);
        }
    }

    pub(super) fn set_muted(&mut self, muted: bool, cx: &mut Context<Self>) {
        self.model.ask_muted(muted);
        self.send(Command::SetMuted(muted), cx);
    }

    /// Seek to the previewed time, if any.
    pub(super) fn commit_scrub(&mut self, cx: &mut Context<Self>) {
        if let Some(seconds) = self.scrub.commit() {
            self.seek_target = Some(seconds);
            self.send(Command::Seek(seconds), cx);
        }
        cx.notify();
    }

    /// How far one key press or screen reader step moves a range.
    pub(super) fn range_step(&self, id: RangeId) -> f64 {
        match id {
            RangeId::Volume => KEY_STEP,
            RangeId::Seek => self.controls.seek_step(false),
        }
    }

    /// A screen reader moves a range, with no key or pointer behind it.
    pub(super) fn range_action(
        &mut self,
        id: RangeId,
        action: Action,
        data: Option<&ActionData>,
        cx: &mut Context<Self>,
    ) {
        self.chrome.activity(Instant::now());
        match (action, data) {
            (Action::Increment, _) => {
                self.step_range(id, "right", self.range_step(id), cx);
            }
            (Action::Decrement, _) => {
                self.step_range(id, "left", self.range_step(id), cx);
            }
            (Action::SetValue, Some(ActionData::NumericValue(value))) => match id {
                RangeId::Volume => self.set_volume(value.round().clamp(0.0, 100.0) as u8, cx),
                RangeId::Seek => {
                    self.scrub.preview(*value, self.model.duration);
                    self.commit_scrub(cx);
                }
            },
            _ => {}
        }
        cx.notify();
    }

    /// Tab moved the focus, or a screen reader pressed a control. Neither comes by [`Self::key_down`],
    /// and like the keys that do, they show the controls and open panels with their focus.
    pub fn keyboard_arrived(&mut self, cx: &mut Context<Self>) {
        self.keyboard_active = true;
        self.panels.release_press();
        self.chrome.activity(Instant::now());
        cx.notify();
    }

    fn step_range(
        &mut self,
        id: RangeId,
        key: &str,
        seek_step: f64,
        cx: &mut Context<Self>,
    ) -> bool {
        let sign = match key {
            "left" | "down" => -1.0,
            "right" | "up" => 1.0,
            "home" | "end" => 0.0,
            _ => return false,
        };
        match id {
            RangeId::Volume => {
                let volume = match key {
                    "home" => 0.0,
                    "end" => 100.0,
                    _ => f64::from(self.model.shown_volume()) + sign * KEY_STEP,
                };
                self.set_volume(volume.round().clamp(0.0, 100.0) as u8, cx);
            }
            RangeId::Seek => {
                let Some(duration) = self.model.duration else {
                    return true;
                };
                let seconds = match key {
                    "home" => 0.0,
                    "end" => duration,
                    _ => {
                        // Presses before the host echoes the last seek build on it.
                        let base = self.seek_target.unwrap_or(self.model.time.unwrap_or(0.0));
                        self.scrub.shown(base) + sign * seek_step
                    }
                };
                self.scrub.preview(seconds, Some(duration));
                self.commit_scrub(cx);
            }
        }
        cx.notify();
        true
    }

    /// Offer a key to the player; `None` leaves it to the rest of the window.
    pub fn key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<KeyAction> {
        if pointer::is_sentinel(event) {
            // The idle-pointer hide: not activity, and nothing else may see it.
            return Some(KeyAction::Handled);
        }
        if keyboard::reserved(event) {
            return None;
        }
        let key = event.keystroke.key.as_str();
        // A control focused by a click is not where the keyboard is: keys go to the shortcuts.
        let clicked = !self.keyboard_active;
        self.keyboard_active = true;
        self.panels.release_press();
        self.ui.select_pressed_closed = None;
        self.chrome.activity(Instant::now());
        cx.notify();
        if self.ui.edit.is_some() {
            // The editor owns every key (Escape cancels it) until it closes.
            return self
                .edit_key(key, event.keystroke.key_char.as_deref(), window, cx)
                .then_some(KeyAction::Handled);
        }
        if self.ui.select.is_some() {
            if key == "escape" {
                self.ui.select = None;
                return Some(KeyAction::Handled);
            }
            return self.select_key(key, cx).then_some(KeyAction::Handled);
        }
        if key == "escape" {
            if self.scrub.dragging() || self.scrub.pending() || self.volume_drag {
                self.scrub.cancel();
                self.volume_drag = false;
                return Some(KeyAction::Handled);
            }
            let in_panel = self.focus.panel.contains_focused(window, cx);
            if self.panels.active() == Some(PanelId::Sources) && self.party_ui.ask.take().is_some()
            {
                if in_panel {
                    window.focus(&self.focus.panel, cx);
                }
                return Some(KeyAction::Handled);
            }
            if let Some(restore) = self.panels.escape(in_panel) {
                self.apply_change(Change::Closed, window, cx);
                if let Some(panel) = restore {
                    window.focus(&self.focus.controls[Control::trigger(panel) as usize], cx);
                }
                return Some(KeyAction::Handled);
            }
            if window.is_fullscreen() {
                if self.controls.escape_fullscreen && !event.is_held {
                    self.toggle_fullscreen(window, cx);
                }
                return Some(KeyAction::Handled);
            }
            if event.is_held {
                return Some(KeyAction::Handled);
            }
            return Some(KeyAction::Close);
        }
        let zone = if self.focus.panel.contains_focused(window, cx) {
            FocusZone::Panel
        } else if self.focus.volume.is_focused(window) {
            FocusZone::Range(RangeId::Volume)
        } else if self.focus.seek.is_focused(window) {
            FocusZone::Range(RangeId::Seek)
        } else if self.focus.button_focused(window) {
            if clicked {
                // Let go of it, or the next Space would press it again.
                self.release_focus(window, cx);
                FocusZone::Nothing
            } else {
                FocusZone::Button
            }
        } else {
            FocusZone::Nothing
        };
        let seek_step = self.controls.seek_step(event.keystroke.modifiers.shift);
        match keyboard::route(key, zone, self.panels.active().is_some()) {
            Route::Panel => return self.panel_key(key, window, cx),
            // Keys a range does not step, Space among them, fall through to the shortcuts.
            Route::Range(id) if self.step_range(id, key, seek_step, cx) => {
                return Some(KeyAction::Handled);
            }
            Route::Range(_) => {}
            // The focused button activates itself when the key is released.
            Route::Button => return None,
            Route::Shortcut => {}
        }
        match keyboard::shortcut(
            key,
            self.model.shown_volume(),
            self.model.shown_muted(),
            seek_step,
        )? {
            Shortcut::Command(Command::TogglePause) => self.toggle_pause(cx),
            Shortcut::Command(Command::SetVolume(volume)) => self.set_volume(volume, cx),
            Shortcut::Command(Command::SetMuted(muted)) => self.set_muted(muted, cx),
            Shortcut::Command(command) => self.send(command, cx),
            Shortcut::Fullscreen => self.toggle_fullscreen(window, cx),
        }
        Some(KeyAction::Handled)
    }

    fn panel_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<KeyAction> {
        let id = self.panels.active()?;
        let content = self.panel_content(id, cx)?;
        let button = self.focus.panels.focused(window).is_some();
        match keyboard::panel_key(key, button) {
            PanelKey::Move(delta) => {
                self.panels.row = next_row(self.panels.row, delta, &self.navigable(id, &content));
                // Enter now means the row, not the button left behind.
                let asked = self.party_ui.ask.take().is_some();
                if asked || (button && self.panels.row.is_some()) {
                    window.focus(&self.focus.panel, cx);
                }
                if id == PanelId::Subtitles {
                    // The open tab's page lists its rows from 0.
                    if let Some(row) = self.panels.row {
                        let first = self.subtitle_tab_rows(&content).start;
                        self.scrolls[4].scroll_to_item(row - first);
                    }
                } else if let Some(row) = self.panels.row
                    && let Some(item) = content
                        .items()
                        .iter()
                        .position(|item| *item == content::Item::Row(row))
                {
                    self.scrolls[id as usize].scroll_to_item(item);
                }
                cx.notify();
                Some(KeyAction::Handled)
            }
            PanelKey::Choose => {
                let navigable = self.navigable(id, &content);
                if let Some(row) = self
                    .panels
                    .row
                    .filter(|row| navigable.get(*row).copied().unwrap_or(false))
                    .and_then(|row| content.row(row))
                    .cloned()
                    && !row.disabled
                {
                    self.select_row(row.key, window, cx);
                }
                Some(KeyAction::Handled)
            }
            PanelKey::Leave => None,
        }
    }

    /// Scrolls the copy being asked about into view, its question with it.
    pub(super) fn show_ask(&mut self, cx: &Context<Self>) {
        let Some(content) = self.panel_content(PanelId::Sources, cx) else {
            return;
        };
        let Some(row) = content.rows().position(|row| row.confirm) else {
            return;
        };
        self.panels.row = Some(row);
        if let Some(item) = content
            .items()
            .iter()
            .position(|item| *item == content::Item::Row(row))
        {
            self.scrolls[PanelId::Sources as usize].scroll_to_item(item);
        }
    }

    /// The rows the keyboard can reach: enabled ones, and in Subtitles only the open tab's.
    fn navigable(&self, id: PanelId, content: &Content) -> Vec<bool> {
        let mut enabled = content.enabled();
        if id == PanelId::Subtitles {
            let visible = self.subtitle_tab_rows(content);
            for (index, on) in enabled.iter_mut().enumerate() {
                *on &= visible.contains(&index);
            }
        }
        enabled
    }

    /// The Subtitles rows on the open tab: the languages, the tracks, or none on Appearance.
    fn subtitle_tab_rows(&self, content: &Content) -> std::ops::Range<usize> {
        let languages = content.sections[0].rows.len();
        match self.ui.subs.tab {
            super::subtitles::Tab::Languages => 0..languages,
            super::subtitles::Tab::Variants => languages..content.enabled().len(),
            super::subtitles::Tab::Settings => 0..0,
        }
    }

    /// The rows a panel shows now; the sources page is rebuilt only when its inputs change.
    pub(super) fn panel_content(&mut self, id: PanelId, cx: &Context<Self>) -> Option<Rc<Content>> {
        match id {
            PanelId::Audio => Some(Rc::new(content::audio(
                &self.model.shown_audio(),
                self.model.status,
            ))),
            PanelId::Sources => {
                // Nothing plays until a copy is chosen, so no row is selected.
                let current = if self.choosing(cx) {
                    content::NOTHING_PLAYS
                } else {
                    self.model.source
                };
                let guest = self.guest_view(cx);
                if let Some(cache) = &self.sources
                    && cache.fresh(&self.groups, current, &guest)
                {
                    return Some(cache.content.clone());
                }
                let content = Rc::new(match &guest {
                    Some(guest) => content::guest_sources(&self.groups, current, guest),
                    None => content::sources(&self.groups, current),
                });
                self.sources = Some(SourcesCache {
                    groups: self.groups.clone(),
                    current,
                    guest,
                    content: content.clone(),
                });
                Some(content)
            }
            PanelId::Subtitles => Some(Rc::new(content::subtitles(
                &self
                    .ui
                    .subs
                    .view(&self.model.shown_subtitles())
                    .for_preferences(&self.ui.prefs),
                self.follows_host_subtitles(cx),
            ))),
            PanelId::Settings | PanelId::Party => None,
        }
    }

    /// Activate a row: select an audio track, or switch source and close the panel.
    pub(super) fn select_row(&mut self, key: RowKey, window: &mut Window, cx: &mut Context<Self>) {
        match key {
            RowKey::Audio(id) => {
                self.choose_audio(id, cx);
                self.remember_audio(cx);
            }
            RowKey::Language(choice) => self.choose_language(choice, cx),
            RowKey::Subtitle(id) => self.choose_subtitle(id, cx),
            RowKey::Source(source) => {
                if let Some(guest) = self.guest_view(cx) {
                    self.choose_copy(source, &guest, window, cx);
                    return;
                }
                if source != self.model.source && self.pending_source != Some(source) {
                    self.pending_source = Some(source);
                    self.send(Command::SwitchSource(source), cx);
                }
                if let Some(change) = self.panels.close() {
                    self.apply_change(change, window, cx);
                }
            }
        }
        cx.notify();
    }

    /// Keep the audio the viewer just chose for the rest of the show.
    fn remember_audio(&self, cx: &mut Context<Self>) {
        let tracks = self.model.shown_audio();
        let playing = tracks.iter().find(|track| track.selected);
        if let (Some(audio), Some(show), Some(services)) = (
            playing.and_then(crate::playback::habits::AudioHabit::of),
            self.show_playing(cx),
            self.services(cx),
        ) {
            let writer = services.clone();
            // In order, so the last choice is the one kept.
            services.habit_writes.spawn(&services.runtime, async move {
                let _ = tokio::task::spawn_blocking(move || {
                    writer.update_series_habits(&show, |habits| habits.audio = Some(audio));
                })
                .await;
            });
        }
    }

    /// The show whose episode plays, for what is remembered about it. A file shared in a party
    /// is no show of the viewer's.
    fn show_playing(&self, cx: &gpui::App) -> Option<String> {
        let state = self.state.read(cx);
        let playing = state.playback.selection.as_ref()?;
        let episode = playing.film.id == self.id
            && playing.video_id != self.id
            && !crate::party::share::is_shared(&self.id);
        episode.then(|| self.id.clone())
    }

    /// Put a newly opened episode in the audio the show was last watched in, unless a party's
    /// host chooses it. Once per source, so a change made here afterwards stands.
    pub(super) fn restore_audio(&mut self, cx: &mut Context<Self>) {
        if self.audio_restored || self.model.audio.is_empty() || self.follows_host_audio(cx) {
            return;
        }
        let Some((show, services)) = self.show_playing(cx).zip(self.services(cx)) else {
            return;
        };
        self.audio_restored = true;
        let habit = services.series_habits(&show).audio;
        if let Some(id) = habit.and_then(|habit| habit.find(&self.model.audio)) {
            self.choose_audio(id, cx);
        }
    }

    pub(super) fn choose_audio(&mut self, id: i64, cx: &mut Context<Self>) {
        self.model.ask_audio(id);
        self.send(Command::SelectAudio(id), cx);
    }

    /// A trigger activation.
    pub(super) fn toggle_panel(
        &mut self,
        id: PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(change) = self.panels.toggle(id, self.keyboard_active) {
            self.apply_change(change, window, cx);
        }
    }

    /// Open a panel from the overlays and the heavy-source notice.
    pub(super) fn show_panel(&mut self, id: PanelId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(change) = self.panels.open(id, self.keyboard_active) {
            self.apply_change(change, window, cx);
        }
    }

    pub(super) fn apply_change(
        &mut self,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        if matches!(change, Change::Closed | Change::Switched { .. }) {
            self.ui.select = None;
            self.ui.edit = None;
            self.ui.color_open = false;
            self.party_ui.ask = None;
        }
        if self.panels.active() == Some(PanelId::Subtitles) && change != Change::Closed {
            self.ui
                .subs
                .pin(&self.ui.prefs, &self.model.shown_subtitles());
        }
        if self.panels.active() == Some(PanelId::Settings) && change != Change::Closed {
            self.refresh_discord(cx);
        }
        match change {
            Change::Opened => {
                let root = self.measures.root.get();
                self.panel_motion.bottom = self
                    .measures
                    .pill
                    .get()
                    .filter(|pill| pill.size.height > gpui::px(0.0))
                    .or(self.measures.seek_pill.get())
                    .map_or(FALLBACK_BOTTOM, |anchor| {
                        f32::from(root.bottom() - anchor.top()) + PILL_GAP
                    });
                self.panel_motion.apply(change, None, now);
            }
            Change::Switched { .. } => {
                if let Some(to) = self.panels.active() {
                    self.measures.pages[to as usize].set(None);
                }
                let from = self.measures.surface.get().map(|surface| surface.size);
                self.panel_motion.apply(change, from, now);
            }
            Change::Closed => self.panel_motion.apply(change, None, now),
        }
        if matches!(change, Change::Opened) && self.panels.take_focus_on_open() {
            window.focus(&self.focus.panel, cx);
            if let Some(id) = self.panels.active()
                && let Some(content) = self.panel_content(id, cx)
            {
                self.panels.row = initial_row(content.selected(), &self.navigable(id, &content));
            }
        }
        cx.notify();
    }
}
