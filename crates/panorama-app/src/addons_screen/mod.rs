//! The Addons screen: install from a link, reorder and remove, pick the film details source,
//! and keep a TMDB key for film titles and an MDBList key for ratings.
use crate::theme::Place;
mod actions;
mod backend;
mod choices;
pub mod fixture;
mod install_view;
mod installed_view;
mod key_view;
pub mod model;
#[cfg(test)]
mod model_tests;
mod source_view;
mod state;
#[cfg(test)]
mod state_tests;
mod widgets;

use crate::theme::space;
use crate::{
    app::AppShell,
    app_state::{Account, AppState},
    args::Args,
    image_cache::ImageCache,
    theme::{Column, Typography},
    transition::Tween,
    ui::empty_state::EmptyState,
};
use backend::{Backend, Token};
use gpui::{
    AppContext, Context, Entity, FocusHandle, Render, ScrollHandle, Subscription, Window, div,
    prelude::*, px,
};
use gpui_component::input::{InputEvent, InputState};
use model::{InstallFlow, InstalledRow, PreviewCard, Screen, screen};
use panorama_core::addons::AddonKey;
use state::{Latest, MetaState};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Instant,
};
use widgets::View;

/// One focusable control, keyed so handles survive reordering.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Slot {
    Check,
    Reorder,
    Preview,
    Install,
    KeepBoth,
    Setup,
    Cancel,
    Retry,
    SignIn,
    Up(AddonKey),
    Down(AddonKey),
    Configure(AddonKey),
    Remove(AddonKey),
    ConfirmRemove(AddonKey),
    Keep(AddonKey),
    Radio(Option<AddonKey>),
    KeySave(key_view::Provider),
    KeyRemove(key_view::Provider),
}

/// Retained Addons entry with its own scroll, focus and in-flight work.
pub struct Addons {
    shell: gpui::WeakEntity<AppShell>,
    state: Entity<AppState>,
    args: Args,
    id: u64,
    scroll: ScrollHandle,
    backend: Option<Backend>,
    images: Entity<ImageCache>,
    input: Entity<InputState>,
    flow: InstallFlow<Token>,
    shown: Option<PreviewCard>,
    reveal: Tween,
    measured: Rc<Cell<f32>>,
    loading: bool,
    load_failed: bool,
    seeded: bool,
    rows: Vec<InstalledRow>,
    reordering: bool,
    meta: MetaState,
    previews: Latest,
    focus_after: Option<AddonKey>,
    slide: HashMap<AddonKey, Tween>,
    present: HashMap<AddonKey, Tween>,
    leaving: HashSet<AddonKey>,
    notice: Option<String>,
    pending_input: Option<String>,
    /// Preview `pending_input` once it is in the field.
    preview_pending: bool,
    notice_generation: u64,
    handles: HashMap<Slot, FocusHandle>,
    launched: Instant,
    signed_in: bool,
    tmdb: key_view::SavedKey,
    mdblist: key_view::SavedKey,
    _subscriptions: [Subscription; 5],
}

fn signed_in(state: &AppState) -> bool {
    matches!(state.account.status, Account::SignedIn(_))
}

impl Addons {
    /// Create one history entry's view and start reading the installed list.
    pub fn new(
        shell: gpui::WeakEntity<AppShell>,
        state: Entity<AppState>,
        args: Args,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Paste an addon link ending in manifest.json")
        });
        let input_events =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit(window, cx),
                InputEvent::Change => this.input_changed(cx),
                _ => {}
            });
        let tmdb_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Paste your API key or read access token")
        });
        let tmdb_events = cx.subscribe_in(&tmdb_input, window, |this, _, event, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.save_key(key_view::Provider::Tmdb, false, window, cx);
            }
        });
        let mdblist_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Paste your API key")
        });
        let mdblist_events =
            cx.subscribe_in(&mdblist_input, window, |this, _, event, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.save_key(key_view::Provider::MdbList, false, window, cx);
                }
            });
        let account = cx.observe(&state, |this, state, cx| {
            // Opened while Panorama couldn't start, and it has since.
            if this.backend.is_none()
                && let Some(services) = state.read(cx).services.clone()
            {
                this.backend = Some(Backend::new(
                    services.session.clone(),
                    services.runtime.clone(),
                ));
                let saved = |key: &key_view::SavedKey, value: Option<String>| {
                    key_view::SavedKey::new(key.input.clone(), value.as_deref())
                };
                this.tmdb = saved(&this.tmdb, services.tmdb_key());
                this.mdblist = saved(&this.mdblist, services.mdblist_key());
            }
            let now = signed_in(state.read(cx));
            if now != this.signed_in {
                this.signed_in = now;
                this.rows.clear();
                this.reordering = false;
                this.leaving.clear();
                this.flow = InstallFlow::Idle;
                this.pending_input = Some(String::new());
                this.notice = None;
                this.previews.next();
                this.input
                    .update(cx, |input, cx| input.set_readonly(false, cx));
                if now {
                    this.reload(cx);
                }
            }
            cx.notify();
        });
        let shell_observer = match shell.upgrade() {
            Some(shell) => cx.observe(&shell, |_, _, cx| cx.notify()),
            None => cx.on_release(|_, _| {}),
        };
        // Opening the screen asks every server again, so what it shows is fresh.
        state.update(cx, |state, cx| {
            state.check_addons(std::time::Duration::ZERO, cx);
            if args.fixtures && signed_in(state) {
                state.account.addon_health =
                    fixture::health(args.addon_trouble).into_iter().collect();
                state.account.stream_trouble = args.addon_trouble;
            }
        });
        let current = state.read(cx);
        let backend = current
            .services
            .as_ref()
            .map(|services| Backend::new(services.session.clone(), services.runtime.clone()));
        let images = current.images.clone();
        let tmdb_key = current
            .services
            .as_ref()
            .and_then(|services| services.tmdb_key());
        let mdblist_key = current
            .services
            .as_ref()
            .and_then(|services| services.mdblist_key());
        let is_signed_in = signed_in(current);
        let mut addons = Self {
            shell,
            state,
            args,
            id,
            scroll: ScrollHandle::new(),
            backend,
            images,
            input,
            flow: InstallFlow::Idle,
            shown: None,
            reveal: Tween::fixed(0.0),
            measured: Rc::new(Cell::new(0.0)),
            loading: false,
            load_failed: false,
            seeded: false,
            rows: vec![],
            reordering: false,
            meta: MetaState::default(),
            previews: Latest::default(),
            focus_after: None,
            slide: HashMap::new(),
            present: HashMap::new(),
            leaving: HashSet::new(),
            notice: None,
            pending_input: None,
            preview_pending: false,
            notice_generation: 0,
            handles: HashMap::new(),
            launched: Instant::now(),
            signed_in: is_signed_in,
            tmdb: key_view::SavedKey::new(tmdb_input, tmdb_key.as_deref()),
            mdblist: key_view::SavedKey::new(mdblist_input, mdblist_key.as_deref()),
            _subscriptions: [
                input_events,
                account,
                shell_observer,
                tmdb_events,
                mdblist_events,
            ],
        };
        if is_signed_in {
            addons.reload(cx);
        }
        addons
    }

    fn handle(&mut self, slot: Slot, cx: &mut Context<Self>) -> FocusHandle {
        self.handles
            .entry(slot)
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }

    fn view(&self, window: &Window, cx: &Context<Self>) -> View {
        let (theme, active, keyboard, reduced) = self
            .shell
            .upgrade()
            .map(|shell| {
                let shell = shell.read(cx);
                (
                    shell.theme,
                    shell.is_current(self.id),
                    shell.keyboard_navigation,
                    shell.reduced_motion,
                )
            })
            .unwrap_or_default();
        View {
            theme,
            active,
            keyboard,
            reduced,
            width: f32::from(window.viewport_size().width),
            spin: self.launched.elapsed().as_secs_f32() * std::f32::consts::TAU,
        }
    }

    fn animating(&self, now: Instant, reduced: bool) -> bool {
        self.reveal.moving(now, reduced)
            || self.flow.busy()
            || self.loading
            || self.rows.iter().any(|row| {
                matches!(
                    row.pending,
                    model::RowPending::Removing | model::RowPending::Moving
                )
            })
            || self.slide.values().any(|t| t.moving(now, reduced))
            || self.present.values().any(|t| t.moving(now, reduced))
    }

    fn settle(&mut self, now: Instant, reduced: bool) {
        self.flow.expire(now);
        let gone: Vec<_> = self
            .leaving
            .iter()
            .filter(|key| {
                self.present
                    .get(*key)
                    .is_none_or(|t| t.value(now, reduced) <= 0.0 && !t.moving(now, reduced))
            })
            .cloned()
            .collect();
        for key in &gone {
            self.present.remove(key);
        }
        state::finish_leaving(&mut self.rows, &mut self.leaving, &gone);
        self.slide.retain(|_, t| t.moving(now, reduced));
    }
}

impl Render for Addons {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.view(window, cx);
        let theme = view.theme;
        let now = Instant::now();
        self.settle(now, view.reduced);
        if let Some(key) = self.focus_after.take() {
            self.handle(Slot::Remove(key), cx).focus(window, cx);
        }
        // A `stremio://` link someone opened: shown and previewed, never installed unasked.
        if let Some(link) = self
            .state
            .update(cx, |state, _| state.account.take_addon_link())
        {
            self.pending_input = Some(link);
            self.preview_pending = true;
        }
        if let Some(value) = self.pending_input.take() {
            self.input.update(cx, |input, cx| {
                input.set_readonly(false, cx);
                input.set_value(value, window, cx);
            });
            if std::mem::take(&mut self.preview_pending) && signed_in(self.state.read(cx)) {
                self.submit(window, cx);
            }
        }
        let (is_signed_in, runtime_error) = {
            let state = self.state.read(cx);
            (signed_in(state), state.runtime_error.clone())
        };
        let current = screen(is_signed_in, self.loading, self.load_failed);
        let col = Column::at(view.width);
        let mut page = div().in_column(col).page_ends().child(
            div()
                .id("addons-title")
                .title()
                .text_color(theme.ink)
                .role(gpui::Role::Heading)
                .aria_label("Addons")
                .child("Addons"),
        );
        if let Some(message) = runtime_error {
            let focus = self.handle(Slot::Retry, cx);
            page =
                page.child(
                    EmptyState {
                        message,
                        label: "Reload Panorama",
                        theme,
                        focus: &focus,
                        active: view.active,
                        keyboard: view.keyboard,
                    }
                    .render(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |state, cx| state.reload(cx))
                    })),
                );
        } else if current == Screen::SignedOut {
            let focus = self.handle(Slot::SignIn, cx);
            page = page.child(
                div().mt(space::XL).child(
                    EmptyState {
                        message: "Sign in to manage addons.".into(),
                        label: "Sign in",
                        theme,
                        focus: &focus,
                        active: view.active,
                        keyboard: view.keyboard,
                    }
                    .render(cx.listener(|this, _, window, cx| {
                        let _ = this
                            .shell
                            .update(cx, |shell, cx| shell.open_login(window, cx));
                    })),
                ),
            );
        } else {
            self.images.update(cx, |images, _| images.begin_frame());
            page = page
                .child(self.install_section(view, window, cx))
                .child(self.installed_section(current, view, window, cx));
            if current == Screen::Ready {
                page = page.child(self.source_section(view, window, cx));
            }
            self.images
                .update(cx, |images, cx| images.finish_frame(window, cx));
        }
        page = page
            .child(self.key_section(key_view::Provider::MdbList, view, window, cx))
            .child(self.key_section(key_view::Provider::Tmdb, view, window, cx));
        // Debug scrolls (`--scroll`), once the list has laid out.
        let max = f32::from(self.scroll.max_offset().y);
        let debug_scroll =
            !self.args.scroll.is_empty() && self.launched.elapsed().as_secs_f32() < 1.0;
        if debug_scroll && max > 0.0 {
            let top = self.args.scroll.iter().sum::<f32>().min(max).max(0.0);
            self.scroll.set_offset(gpui::point(px(0.0), px(-top)));
        }
        if debug_scroll || self.animating(now, view.reduced) {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            window.request_animation_frame();
        }
        div()
            .id("addons-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(crate::theme::keep_focus_in_view(&self.scroll, page))
    }
}
