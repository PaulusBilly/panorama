//! Actions of the subtitle and settings panels: loading, applying live, saving off the GPUI thread.
use super::{
    Player,
    edit::{Edit, Outcome, Target},
    picker::{Hsv, Part},
    prefs_ui::{OpenSelect, SelectId, apply_select, select_items},
    subtitles::{Choice, Lang, Source, UserDelay, effective_delay},
};
use crate::playback::{
    host::Command,
    output::{self, PlaybackSettings},
    prefs::{self, Loaded},
    subtitle_prefs::{self, Field, FontWeight, Rgb, SubtitlePreferences},
    subtitle_render::{self, Renderer, SubtitleSetup, renderer_for},
    subtitle_timing::Timing,
};
use futures::StreamExt;
use gpui::{Context, Window};
use std::sync::Arc;

impl Player {
    pub(super) fn services(&self, cx: &gpui::App) -> Option<Arc<crate::services::Services>> {
        self.state.read(cx).services.clone()
    }

    /// Read the stored preferences on a blocking worker once playback starts.
    pub(super) fn load_prefs(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services(cx) else {
            self.prefs_loaded(Loaded::default(), cx);
            return;
        };
        let runtime = services.runtime.clone();
        let store = services.store.clone();
        cx.spawn(async move |entity, cx| {
            let loaded = runtime
                .spawn_blocking(move || prefs::load(store.as_deref()))
                .await
                .unwrap_or_default();
            let _ = entity.update(cx, |player, cx| player.prefs_loaded(loaded, cx));
        })
        .detach();
    }

    fn prefs_loaded(&mut self, loaded: Loaded, cx: &mut Context<Self>) {
        self.controls = loaded.controls;
        self.ui.prefs = loaded.subtitles;
        if let Some(prefs) = self.args.subtitle_prefs.clone() {
            self.ui.prefs = prefs;
        }
        self.ui.delay = UserDelay::new(self.ui.prefs.delay);
        self.ui.output = self.args.playback_settings.clone().unwrap_or(loaded.output);
        // Capture overrides must never reach the real store.
        self.ui.ephemeral =
            self.args.subtitle_prefs.is_some() || self.args.playback_settings.is_some();
        self.ui.loaded = true;
        self.sync_subtitles(cx);
        self.restore_language(cx);
        self.send_subtitles(cx);
        self.reconcile_devices(cx);
        if self.ui.output != PlaybackSettings::default() {
            self.apply_output(cx);
        }
        cx.notify();
    }

    /// The renderer of the selected subtitle track.
    pub(super) fn renderer(&self) -> Renderer {
        let tracks = self.model.shown_subtitles();
        match tracks.iter().find(|track| track.selected) {
            None => Renderer::Gpui,
            // A selected track of unknown codec is left to mpv.
            Some(track) => renderer_for(
                Some(track.codec.as_deref().unwrap_or("")),
                self.ui.prefs.style_ass,
            ),
        }
    }

    /// Tell the host when the preferences or the selected track's renderer changed.
    pub(super) fn sync_subtitles(&mut self, cx: &mut Context<Self>) {
        self.send_setup(false, cx);
    }

    /// `delay_moved` when it is the viewer who moved the delay.
    fn send_setup(&mut self, delay_moved: bool, cx: &mut Context<Self>) {
        if !self.ui.loaded {
            return;
        }
        let Some(state) = subtitle_render::plan(
            self.ui.applied.as_ref(),
            &self.shown_prefs(),
            self.renderer(),
        ) else {
            return;
        };
        let setup = SubtitleSetup {
            delay_moved,
            ..SubtitleSetup::new(&state.0, state.1)
        };
        self.ui.applied = Some(state);
        self.send(Command::Subtitles(Box::new(setup)), cx);
    }

    /// A saved output that is no longer present falls back to the system default.
    pub(super) fn reconcile_devices(&mut self, cx: &mut Context<Self>) {
        if !self.ui.loaded || self.model.devices.is_empty() {
            return;
        }
        let mut settings = self.ui.output.clone();
        if let Some(notice) = output::reconcile(&mut settings, &self.model.devices) {
            self.ui.output = settings;
            self.apply_output(cx);
            self.schedule_save(1, cx);
            self.ui.notice = Some(notice);
            cx.notify();
        }
    }

    fn apply_output(&mut self, cx: &mut Context<Self>) {
        self.send(Command::Sound(self.ui.output.sound), cx);
        self.ui.situation = self.situation(cx);
        self.send(
            Command::Output(output::properties(
                &self.ui.output,
                output::HINT_SUPPORTED,
                self.ui.situation,
            )),
            cx,
        );
    }

    fn situation(&self, cx: &gpui::App) -> output::Situation {
        output::Situation {
            solo: self.state.read(cx).active_party().is_none(),
            hdr: self
                .services(cx)
                .and_then(|services| services.performance.view().hdr),
        }
    }

    /// Mid-film, a party that starts or ends changes what may pace playback, and HDR turned on
    /// or off whether the monitor's profile applies.
    pub(super) fn sync_output(&mut self, cx: &mut Context<Self>) {
        if self.ui.loaded
            && output::outdated(&self.ui.output, self.ui.situation, self.situation(cx))
        {
            self.apply_output(cx);
        }
    }

    fn set_output(&mut self, settings: PlaybackSettings, cx: &mut Context<Self>) {
        self.ui.output = settings;
        self.ui.notice = None;
        self.apply_output(cx);
        self.schedule_save(1, cx);
        cx.notify();
    }

    /// The timing of the track that shows, once the viewer asked about it.
    pub(super) fn shown_timing(&self) -> Option<Timing> {
        self.model.timings.get(&self.shown_subtitle()?).copied()
    }

    /// The preferences as they apply to the track that shows.
    pub(super) fn shown_prefs(&self) -> SubtitlePreferences {
        SubtitlePreferences {
            delay: effective_delay(self.ui.delay, self.shown_timing()),
            ..self.ui.prefs.clone()
        }
    }

    /// One minus or plus press on a stepper.
    pub(super) fn adjust(&mut self, field: Field, direction: i32, cx: &mut Context<Self>) {
        let mut prefs = self.shown_prefs();
        prefs.step(field, direction);
        self.set_field(field, prefs.get(field), cx);
    }

    /// Set a stepper from a typed value.
    pub(super) fn set_field(&mut self, field: Field, value: f64, cx: &mut Context<Self>) {
        if field == Field::Delay {
            self.ui.delay.set(value, self.shown_timing());
        } else {
            self.ui.prefs.set(field, value);
        }
        self.prefs_changed(field, cx);
    }

    /// Choose a text colour.
    pub(super) fn set_color(&mut self, color: Rgb, cx: &mut Context<Self>) {
        self.ui.prefs.text_color = color;
        self.prefs_changed(Field::TextOpacity, cx);
    }

    /// Choose a font weight.
    pub(super) fn set_weight(&mut self, weight: FontWeight, cx: &mut Context<Self>) {
        self.ui.prefs.font_weight = weight;
        self.prefs_changed(Field::FontSize, cx);
    }

    fn prefs_changed(&mut self, field: Field, cx: &mut Context<Self>) {
        self.send_setup(field == Field::Delay, cx);
        if field != Field::Delay {
            self.schedule_save(0, cx);
        }
        cx.notify();
    }

    /// Pick a language in the Language column.
    pub(super) fn choose_language(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let selection = self.ui.subs.choose(choice, &self.model.shown_subtitles());
        if let Some(id) = selection {
            self.select_subtitle(id, cx);
        }
        // What the viewer asks for doesn't wait behind what was only likely.
        self.subtitle_wait = None;
        let language = match choice {
            Choice::Off => None,
            // Says nothing about the next film.
            Choice::Lang(Lang::UNKNOWN) => self.ui.prefs.language,
            Choice::Lang(lang) => Some(lang),
        };
        if self.ui.prefs.language != language {
            if language.is_some() && language == self.ui.prefs.secondary_language {
                self.ui.prefs.secondary_language = self.ui.prefs.language;
            }
            self.ui.prefs.language = language;
            self.schedule_save(0, cx);
        }
        self.send_subtitles(cx);
        cx.notify();
    }

    /// Turn on the remembered language once its track shows up: built-in tracks arrive with
    /// the file, an addon's a few seconds later. So does one chosen before it was loaded.
    pub(super) fn restore_language(&mut self, cx: &mut Context<Self>) {
        if self.follows_host_subtitles(cx) {
            return;
        }
        if let Some(id) = self.ui.subs.arrived(&self.model.shown_subtitles()) {
            self.select_subtitle(Some(id), cx);
            return;
        }
        let Some(lang) = self.ui.prefs.language.filter(|_| self.ui.loaded) else {
            return;
        };
        let source = self.ui.prefs.source.as_ref();
        if let Some(id) = self.ui.subs.restore(
            lang,
            self.ui.prefs.secondary_language,
            source,
            &self.model.shown_subtitles(),
        ) {
            self.select_subtitle(Some(id), cx);
        }
    }

    /// List the addons' files and load the likely ones.
    pub(super) fn queue_subtitles(
        &mut self,
        files: Vec<panorama_core::addons::SubtitleSource>,
        cx: &mut Context<Self>,
    ) {
        self.ui.subs.offer(files);
        self.send_subtitles(cx);
    }

    /// Ask the subtitle addons again, telling them what file plays, and put what they answer
    /// ahead of the others, as Stremio does once a video has loaded. Those hold until then,
    /// so the auto-pick can be a file made for this release. A slow addon's are listed when they
    /// come, but no longer waited for.
    pub(super) fn match_subtitles(
        &mut self,
        file: panorama_core::addons::VideoFile,
        cx: &mut Context<Self>,
    ) {
        /// How long the auto-pick waits for the matched answer.
        const MATCH_WAIT: std::time::Duration = std::time::Duration::from_secs(8);
        if !self.match_hold || self.subtitle_match.is_some() {
            return;
        }
        let state = self.state.read(cx);
        let asked = state
            .services
            .clone()
            .zip(self.selection(cx))
            .filter(|_| file != Default::default());
        let Some((services, selection)) = asked else {
            self.match_hold = false;
            self.send_subtitles(cx);
            return;
        };
        let addons = state.account.installed.clone();
        let (kind, id) = (selection.film.kind, selection.video_id.clone());
        let chosen = services
            .network
            .class(panorama_core::net::Priority::Selected);
        let mut found = match &services.addons {
            Some(client) => client.at(chosen).subtitles_for(&addons, kind, &id, &file),
            None => futures::stream::empty().boxed(),
        };
        self.subtitle_match = Some(cx.spawn(async move |entity, cx| {
            let timer = cx.background_executor().timer(MATCH_WAIT);
            let matched = match futures::future::select(found.next(), Box::pin(timer)).await {
                futures::future::Either::Left((Some(files), _)) => files,
                _ => vec![],
            };
            let _ = entity.update(cx, |player, cx| {
                player.match_hold = false;
                player.ui.subs.offer_first(matched);
                player.send_subtitles(cx);
            });
            while let Some(late) = found.next().await {
                let _ = entity.update(cx, |player, cx| {
                    player.ui.subs.offer_first(late);
                    player.send_subtitles(cx);
                });
            }
        }));
    }

    /// Load the files somebody may watch, once the preferences say which. mpv downloads each in
    /// turn before its next command, so each goes alone and the next follows once it loaded (or
    /// failed) and restore selected it.
    pub(super) fn send_subtitles(&mut self, cx: &mut Context<Self>) {
        let external = self.external_subtitles();
        if self.subtitle_wait.is_some_and(|before| external <= before) {
            return;
        }
        self.subtitle_wait = None;
        if self.match_hold || !self.ui.loaded {
            return;
        }
        let host = self.host_subtitle(cx);
        if let Some(file) = self.ui.subs.take_due(&self.ui.prefs, host.as_ref()) {
            if self.ui.subs.has_due(&self.ui.prefs, host.as_ref()) {
                self.subtitle_wait = Some(external);
            }
            self.subtitles_expected = self.subtitles_expected.max(external) + 1;
            self.send(Command::AddSubtitles(vec![file]), cx);
        }
        if !self.subtitles_loading(cx) {
            self.ui.subs.stop_awaiting();
        }
    }

    fn external_subtitles(&self) -> usize {
        self.model
            .subtitles
            .iter()
            .filter(|track| track.external)
            .count()
    }

    /// Addon subtitle files somebody may watch are still being looked up, queued, or downloaded.
    pub(super) fn subtitles_loading(&self, cx: &Context<Self>) -> bool {
        self.late_subtitles.is_some()
            || self.match_hold
            || self.external_subtitles() < self.subtitles_expected
            || (self.ui.subs).has_due(&self.ui.prefs, self.host_subtitle(cx).as_ref())
    }

    /// Pick a track in the Track column.
    pub(super) fn choose_subtitle(&mut self, id: i64, cx: &mut Context<Self>) {
        self.ui.subs.choose_track(id, &self.model.shown_subtitles());
        let source = self
            .model
            .subtitles
            .iter()
            .find(|track| track.id == id)
            .map(Source::of);
        if source.is_some() && self.ui.prefs.source != source {
            self.ui.prefs.source = source;
            self.schedule_save(0, cx);
        }
        self.select_subtitle(Some(id), cx);
        cx.notify();
    }

    /// Follow the host's pick. Unlike choosing, this keeps the viewer's own remembered language
    /// and source for films watched alone.
    pub(super) fn follow_subtitle(&mut self, id: Option<i64>, cx: &mut Context<Self>) {
        match id {
            Some(id) => self.ui.subs.choose_track(id, &self.model.shown_subtitles()),
            None => {
                self.ui
                    .subs
                    .choose(Choice::Off, &self.model.shown_subtitles());
            }
        }
        self.select_subtitle(id, cx);
        cx.notify();
    }

    fn select_subtitle(&mut self, id: Option<i64>, cx: &mut Context<Self>) {
        self.model.ask_subtitle(id);
        self.send(Command::SelectSubtitle(id), cx);
        self.sync_subtitles(cx);
    }

    pub(super) fn shown_subtitle(&self) -> Option<i64> {
        let tracks = self.model.shown_subtitles();
        let shown = tracks.iter().find(|track| track.selected);
        shown.map(|track| track.id)
    }

    /// Correct the timing of the track that shows by the film's own subtitles.
    pub(super) fn match_timing(&mut self, id: i64, cx: &mut Context<Self>) {
        self.send(Command::MatchTiming(id), cx);
        cx.notify();
    }

    /// Put a corrected track back, or stop correcting it.
    pub(super) fn undo_timing(&mut self, id: i64, cx: &mut Context<Self>) {
        self.send(Command::UndoTiming(id), cx);
        cx.notify();
    }

    /// Drop the viewer's delay, as the track matches the film without it.
    pub(super) fn reset_delay(&mut self, cx: &mut Context<Self>) {
        self.set_field(Field::Delay, 0.0, cx);
    }

    /// Start editing a stepper's value.
    pub(super) fn begin_edit(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        if !field.editable() {
            return;
        }
        self.commit_edit(window, cx);
        self.ui.edit = Some(Edit::field(field, self.ui.prefs.get(field)));
        window.focus(&self.focus.edit, cx);
        cx.notify();
    }

    /// Commit the open edit (Enter, blur, or a press elsewhere).
    pub(super) fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.ui.edit.take() else {
            return;
        };
        if let (Target::Field(field), Some(value)) = (edit.target, edit.committed()) {
            self.set_field(field, value, cx);
        }
        if edit.target == Target::Hex {
            self.ui.color_open = false;
        }
        if self.focus.edit.is_focused(window) {
            window.focus(&self.focus.panel, cx);
        }
        cx.notify();
    }

    /// Escape: drop the edit without applying it.
    pub(super) fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = self.ui.edit.take() {
            if edit.target == Target::Hex {
                self.ui.color_open = false;
            }
            if self.focus.edit.is_focused(window) {
                window.focus(&self.focus.panel, cx);
            }
            cx.notify();
        }
    }

    /// A press on the picker: start dragging that part from the pointer.
    pub(super) fn picker_press(
        &mut self,
        part: Part,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.ui.color_drag = Some(part);
        self.picker_drag_to(position, cx);
    }

    /// Move the dragged part to the pointer and apply the colour live.
    pub(super) fn picker_drag_to(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(part) = self.ui.color_drag else {
            return;
        };
        let Some(bounds) = self.measures.picker[part as usize].get() else {
            return;
        };
        let fraction = |offset: gpui::Pixels, size: gpui::Pixels| {
            (f32::from(offset) / f32::from(size).max(1.0)).clamp(0.0, 1.0)
        };
        let x = fraction(position.x - bounds.left(), bounds.size.width);
        match part {
            Part::Field => {
                self.ui.picker.s = x;
                self.ui.picker.v = 1.0 - fraction(position.y - bounds.top(), bounds.size.height);
            }
            Part::Hue => self.ui.picker.h = x,
        }
        let color = self.ui.picker.to_rgb();
        if let Some(edit) = &mut self.ui.edit {
            *edit = Edit::hex(&subtitle_prefs::hex(color));
        }
        self.set_color(color, cx);
    }

    /// Open the custom colour popover.
    pub(super) fn open_color(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_edit(window, cx);
        self.ui.color_open = true;
        self.ui.picker = Hsv::from_rgb(self.ui.prefs.text_color);
        self.ui.edit = Some(Edit::hex(&subtitle_prefs::hex(self.ui.prefs.text_color)));
        window.focus(&self.focus.edit, cx);
        cx.notify();
    }

    /// Feed a key to the open editor. Every key is the editor's while it is open, except Tab.
    pub(super) fn edit_key(
        &mut self,
        key: &str,
        key_char: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(edit) = &mut self.ui.edit else {
            return false;
        };
        let outcome = edit.key(key, key_char);
        let (target, draft) = (edit.target, edit.draft.clone());
        match outcome {
            Outcome::Changed => {
                if target == Target::Hex
                    && let Some(color) = subtitle_prefs::parse_strict_hex(&draft)
                {
                    self.ui.picker = self.ui.picker.follow(color);
                    self.set_color(color, cx);
                }
                cx.notify();
            }
            Outcome::Commit => match target {
                Target::Field(_) => self.commit_edit(window, cx),
                Target::Hex => {
                    if subtitle_prefs::parse_strict_hex(&draft).is_some() {
                        self.cancel_edit(window, cx);
                    }
                }
            },
            Outcome::Cancel => self.cancel_edit(window, cx),
            Outcome::Ignored if key == "tab" => {
                self.commit_edit(window, cx);
                return false;
            }
            Outcome::Ignored => {}
        }
        true
    }

    /// A trigger press: open or close a select's menu.
    pub(super) fn toggle_select(&mut self, id: SelectId, cx: &mut Context<Self>) {
        if self.ui.select_pressed_closed.take() == Some(id) {
            return;
        }
        if self.ui.select.is_some_and(|open| open.id == id) {
            self.ui.select = None;
        } else {
            let (_, current) = select_items(id, &self.ui.output, &self.model.devices);
            self.ui.select = Some(OpenSelect {
                id,
                highlight: current,
            });
        }
        cx.notify();
    }

    /// Choose a menu item and close the menu.
    pub(super) fn choose_select(&mut self, id: SelectId, index: usize, cx: &mut Context<Self>) {
        self.ui.select = None;
        let (items, _) = select_items(id, &self.ui.output, &self.model.devices);
        if let Some(item) = items.get(index)
            && let Some(next) = apply_select(id, &item.value, &self.ui.output)
            && next != self.ui.output
        {
            self.set_output(next, cx);
        }
        cx.notify();
    }

    /// Keys while a menu is open; arrows move, Enter or Space choose.
    pub(super) fn select_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(open) = self.ui.select else {
            return false;
        };
        let (items, _) = select_items(open.id, &self.ui.output, &self.model.devices);
        let last = items.len().saturating_sub(1);
        let highlight = match key {
            "down" => (open.highlight + 1).min(last),
            "up" => open.highlight.saturating_sub(1),
            "home" => 0,
            "end" => last,
            "enter" | "space" | " " => {
                self.choose_select(open.id, open.highlight, cx);
                return true;
            }
            "tab" => {
                self.ui.select = None;
                cx.notify();
                return false;
            }
            _ => return true,
        };
        self.ui.select = Some(OpenSelect { highlight, ..open });
        cx.notify();
        true
    }

    /// Change one of the output settings, and apply it.
    pub(super) fn change_output(
        &mut self,
        change: impl FnOnce(&mut PlaybackSettings),
        cx: &mut Context<Self>,
    ) {
        let mut next = self.ui.output.clone();
        change(&mut next);
        self.set_output(next, cx);
    }

    /// Toggle receiver passthrough for the current device.
    pub(super) fn toggle_passthrough(&mut self, cx: &mut Context<Self>) {
        if self.ui.output.passthrough_available() {
            let next = output::with_passthrough(&self.ui.output, !self.ui.output.passthrough());
            self.set_output(next, cx);
        }
    }

    /// Toggle whether the current device's receiver takes `codec`.
    pub(super) fn toggle_codec(&mut self, codec: &'static str, cx: &mut Context<Self>) {
        let takes = self.ui.output.receiver_takes(codec);
        self.set_output(output::with_codec(&self.ui.output, codec, !takes), cx);
    }
}
