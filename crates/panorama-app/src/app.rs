//! The retained window shell and route presentation.
use crate::{
    account_menu::AccountMenu,
    app_state::{Account, AppState},
    args::Args,
    assets, debug,
    join_party::JoinParty,
    login::LoginDialog,
    router::{Destination, History, Route},
    routes,
    sidebar::Sidebar,
    theme::Theme,
    titlebar::Titlebar,
};
use gpui::{
    AnyView, Context, Entity, FocusHandle, KeyDownEvent, NavigationDirection, Render, Task, Window,
    div, prelude::*, px,
};
use gpui_component::WindowExt;
use std::{collections::VecDeque, rc::Rc, sync::mpsc::Sender, time::Instant};

#[path = "app_controls.rs"]
mod controls;
#[path = "app_navigation.rs"]
mod navigation;
#[path = "app_view.rs"]
mod view;

struct Mounted {
    id: u64,
    route: Route,
    view: AnyView,
}

/// App-owned navigation, theme and retained view state.
pub struct AppShell {
    /// The active design palette.
    pub theme: Theme,
    /// Explicit reduced-motion policy.
    pub reduced_motion: bool,
    /// Whether focus indicators belong to keyboard interaction.
    pub keyboard_navigation: bool,
    /// Shared account and service state.
    pub state: Entity<AppState>,
    /// Account popup retained during its exit animation.
    pub menu: AccountMenu,
    /// The sidebar's Join watch party popover.
    pub(crate) join: JoinParty,
    pub(crate) sidebar: Sidebar,
    login: Option<Entity<LoginDialog>>,
    lobby: Option<Entity<crate::party_lobby::PartyLobby>>,
    /// The film page's Sources sheet.
    pub(crate) sources: Option<Entity<crate::source_sheet::SourceSheet>>,
    /// A question the party needs answered, over everything else.
    pub(crate) prompt: Option<Entity<crate::party_prompt::PartyPrompt>>,
    pub(crate) update_dialog: Option<Entity<crate::update_dialog::UpdateDialog>>,
    pending_invite: Option<String>,
    /// An addon or magnet link that arrived while a party question was open.
    pending_link: Option<crate::opened_link::OpenedLink>,
    party_pill: FocusHandle,
    args: Args,
    viewport: gpui::Size<gpui::Pixels>,
    _state: gpui::Subscription,
    pub(crate) history: History,
    cache: VecDeque<Rc<Mounted>>,
    mounted: Option<Rc<Mounted>>,
    /// A card growing into its film page, over the route that is still mounted.
    zoom: Option<crate::zoom::Zoom>,
    /// The card the open film page grew from.
    returning: Option<crate::zoom::Returning>,
    /// Settings' Test playback, over the whole window while it runs.
    pub(crate) test: Option<Entity<crate::playback_test::PlaybackTest>>,
    pub(crate) focus: FocusHandle,
    /// Where the keyboard was on each page left behind, by history entry, for coming back.
    places: std::collections::HashMap<u64, gpui::WeakFocusHandle>,
    /// What had focus before the lobby opened, to hand it back.
    lobby_back: Option<FocusHandle>,
    _focus_lost: gpui::Subscription,
    _keystrokes: gpui::Subscription,
    titlebar: Titlebar,
    launched: Instant,
    screenshot: Option<std::path::PathBuf>,
    capture_scheduled: bool,
    settle: debug::settle::Settle,
    player_transparent: bool,
    outcome: Sender<Result<(), String>>,
    _party: gpui::Subscription,
    invite_written: bool,
    _handoff: Task<()>,
    _visibility: gpui::Subscription,
    _activation: gpui::Subscription,
    #[cfg(windows)]
    _fullscreen: [gpui::Subscription; 2],
}

impl AppShell {
    /// Mount the initial destination after fonts and the component theme are ready.
    pub fn new(
        args: Args,
        state: Entity<AppState>,
        outcome: Sender<Result<(), String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        #[cfg(target_os = "macos")]
        if args.screenshot.is_none() && !args.bench_scroll {
            crate::window_controls::native_quit::install(window, cx);
        }
        let focus = cx.focus_handle().tab_stop(false);
        window.focus(&focus, cx);
        let window_handle = window.window_handle();
        let keystrokes = cx.observe_keystrokes(move |shell, event, window, cx| {
            if window.window_handle() == window_handle && event.keystroke.key == "tab" {
                shell.keyboard_navigation = true;
                if let Some(mounted) = &shell.mounted
                    && let Ok(player) =
                        (mounted.view.clone()).downcast::<crate::routes::player::Player>()
                {
                    player.update(cx, |player, cx| player.keyboard_arrived(cx));
                }
                cx.notify();
            }
        });
        // A control that goes away takes the focus with it, and with nothing focused no key
        // reaches the window's handlers.
        let focus_lost = cx.on_focus_lost(window, |shell, window, cx| {
            let target = window
                .focus_lost_restore_target(cx)
                .unwrap_or_else(|| shell.focus.clone());
            window.focus(&target, cx);
        });
        let state_observer = cx.observe(&state, |_, _, cx| cx.notify());
        let party_observer = cx.observe_in(&state, window, |shell, _, window, cx| {
            shell.follow_party(window, cx);
        });
        let images = state.read(cx).images.clone();
        let visibility = cx.observe_window_visibility(window, move |_, visibility, window, cx| {
            images.update(cx, |images, _| images.set_hidden(!visibility.is_visible()));
            if visibility.is_visible() {
                // Textures may have been given back, so the last frame can't be shown again.
                window.refresh();
            }
        });
        // Back at the window is when a release published meanwhile matters.
        let activation = cx.observe_window_activation(window, |shell, window, cx| {
            if window.is_window_active() {
                shell.take_handoff(window, cx);
                shell.state.update(cx, |state, cx| {
                    state.check_updates(false, cx);
                    // Past midnight, another episode may be out.
                    let row = state.continue_watching.clone();
                    row.update(cx, |row, cx| row.refresh_day(cx));
                });
            }
        });
        let handoff = cx.spawn_in(window, async move |shell, cx| {
            loop {
                let timers = cx.background_executor().clone();
                crate::party::handoff::arrival(&timers).await;
                if shell
                    .update_in(cx, |shell, window, cx| shell.take_handoff(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let theme = Theme::default();
        let mut shell = Self {
            theme,
            reduced_motion: args.reduced_motion,
            keyboard_navigation: false,
            state: state.clone(),
            menu: AccountMenu::new(cx),
            join: JoinParty::new(cx),
            sidebar: Sidebar::new(cx),
            login: None,
            lobby: None,
            sources: None,
            prompt: None,
            update_dialog: None,
            pending_invite: None,
            pending_link: None,
            party_pill: cx.focus_handle(),
            args: args.clone(),
            viewport: window.viewport_size(),
            _state: state_observer,
            history: History::new(args.route.clone()),
            cache: VecDeque::new(),
            mounted: None,
            zoom: None,
            returning: None,
            test: None,
            focus,
            places: Default::default(),
            lobby_back: None,
            _focus_lost: focus_lost,
            _keystrokes: keystrokes,
            titlebar: Titlebar::new(cx),
            launched: Instant::now(),
            screenshot: args.screenshot.clone(),
            capture_scheduled: false,
            settle: debug::settle::Settle::default(),
            player_transparent: false,
            outcome,
            _party: party_observer,
            invite_written: false,
            _handoff: handoff,
            _visibility: visibility,
            _activation: activation,
            #[cfg(windows)]
            _fullscreen: crate::window_controls::fullscreen::keep_fitted(window, cx),
        };
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |shell, cx| shell.request_close(window, cx))
                .is_err()
        });
        shell.present(window, cx);
        if args.signed_out && args.fixtures {
            shell.state.update(cx, |state, cx| {
                state.account.status = Account::SignedOut;
                cx.notify();
            });
        }
        if let Some(problem) = args.runtime_problem {
            shell.state.update(cx, |state, cx| {
                state.playback.runtime_problem = Some(problem);
                cx.notify();
            });
        }
        if let Some(preview) = args.update_preview.as_deref() {
            shell.state.update(cx, |state, _| {
                state.updates = crate::updater::Updates::capture(preview);
            });
        }
        if args.open_account_menu {
            shell.menu.toggle();
        }
        if args.open_update {
            shell.open_update(false, window, cx);
        }
        if args.open_report && args.fixtures {
            shell.state.update(cx, |state, _| {
                state.diagnostics.report_preview = true;
                if let Some(services) = &state.services {
                    crate::fixtures::playback_report(&services.reports);
                }
            });
        }
        if let Some(shown) = args.error_reporting.as_deref().filter(|_| args.fixtures) {
            shell.state.update(cx, |state, _| {
                state.diagnostics.error_reporting_preview = Some(shown == "sample");
                if let Some(services) = &state.services {
                    let allowed = crate::error_reporting::Consent {
                        errors: shown == "on",
                        performance: false,
                    };
                    let _ = services.error_reporting.set(None, allowed);
                }
            });
        }
        if args.source_filters && args.fixtures {
            shell.state.update(cx, |state, _| {
                state.sources.prefs.max_gb = 10;
                state.sources.prefs.hide_torrents = true;
            });
        }
        if args.test_playback {
            shell.start_playback_test(Default::default(), cx);
        }
        if args.open_join {
            shell.toggle_join(window, cx);
        }
        if args.open_sign_in {
            shell.open_login(window, cx);
        }
        if let Some(opened) = args.opened.clone() {
            shell.open_link(opened, window, cx);
        }
        if let Some(invite) = &args.party_join
            && let Err(error) =
                shell.join_party_from_invite(invite, args.party_name.clone(), window, cx)
        {
            crate::debug::log(format!("party join refused: {error}"));
        }
        shell.state.update(cx, |state, cx| {
            if args.party_host {
                state.start_party(args.party_name.clone(), cx);
                if let Some(path) = args.party_share.clone() {
                    state.share_party_file(path, cx);
                }
            }
            if let Some((kind, id)) = args.party_play.clone() {
                state.play_by_id(kind, id.clone(), id, Default::default());
                cx.notify();
            }
        });
        if args.party_preview.is_some() && !matches!(shell.history.current(), Route::Player { .. })
        {
            let view = crate::party_lobby::preview(args.party_preview.as_deref() == Some("host"));
            shell.state.update(cx, |state, _| {
                state.party.live = Some(crate::party::Party::preview(view));
            });
        }
        if let Some(host) = args.open_party_lobby {
            shell.open_party_lobby_preview(host, args.party_alone, window, cx);
        }
        if let Some(kind) = args.open_party_prompt.as_deref()
            && let Some(film) = crate::fixtures::films().into_iter().next()
        {
            use crate::party_prompt::{Ask, Play};
            let ask = match kind {
                "stop" => Ask::StopFilm,
                "end" => Ask::EndParty { shares: false },
                "quit" => Ask::Quit {
                    restart: false,
                    shares: false,
                },
                "share" => Ask::ShareFile,
                "switch" => Ask::JoinOther {
                    invite: String::new(),
                    hosting: Some(true),
                },
                "magnet" => match crate::opened_link::OpenedLink::parse(
                    "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Big+Buck+Bunny",
                ) {
                    Some(crate::opened_link::OpenedLink::Magnet(magnet)) => {
                        Ask::PlayMagnet(Box::new(magnet))
                    }
                    _ => Ask::StopFilm,
                },
                "next" => Ask::JoinFilm(Box::new((
                    film.clone(),
                    film.id.clone(),
                    Default::default(),
                ))),
                _ => Ask::LeaveToPlay(Play::Launch {
                    video_id: film.id.clone(),
                    film: Box::new(film),
                    resume: None,
                }),
            };
            shell.ask_party(ask, window, cx);
        }
        if args.play_hero && args.fixtures {
            cx.defer_in(window, |shell, window, cx| {
                let Some(film) = crate::fixtures::films().into_iter().next() else {
                    return;
                };
                let resume = panorama_core::stremio::ResumePoint {
                    offset_secs: 1200.0,
                    duration_secs: 6100.0,
                    video_id: None,
                };
                // What `home::play_film` does, from inside the shell.
                let id = film.id.clone();
                let video_id = resume.video_id.clone().unwrap_or_else(|| id.clone());
                shell.state.update(cx, |state, cx| {
                    state.launch(film, video_id, Some(resume), Default::default(), cx)
                });
                shell.navigate(crate::router::Route::Player { id }, window, cx);
            });
        }
        shell
    }
}

impl AppShell {
    /// Joins the party an invite link names and opens its lobby. Every way in comes through
    /// here: the sidebar's field, an opened invite link, a second launch's handoff, and a link
    /// the system opens.
    pub(crate) fn join_party_from_invite(
        &mut self,
        invite: &str,
        name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), panorama_core::party::transport::InviteError> {
        panorama_core::party::transport::parse_join(invite)?;
        if self.state.read(cx).closing {
            return Ok(());
        }
        let active = self.state.read(cx).active_party();
        if active.is_some_and(|party| party.same_invite(invite)) {
            if self.lobby.is_none()
                && !self.covers_lobby()
                && !matches!(self.history.current(), Route::Player { .. })
            {
                self.open_party_panel(window, cx);
            }
            cx.activate(true);
            window.activate_window();
            return Ok(());
        }
        if self.covers_lobby() {
            if !self
                .prompt
                .as_ref()
                .is_some_and(|prompt| prompt.read(cx).asks_about(invite))
            {
                self.pending_invite = Some(invite.to_owned());
            }
            return Ok(());
        }
        let current = active.map(|party| party.view.is_host());
        if let Some(hosting) = current {
            if self.join.open {
                self.close_join(window, cx);
            }
            let invite = invite.to_owned();
            self.ask_party(
                crate::party_prompt::Ask::JoinOther {
                    invite,
                    hosting: Some(hosting),
                },
                window,
                cx,
            );
            cx.activate(true);
            window.activate_window();
            return Ok(());
        }
        self.join_party_now(invite, name, window, cx)
    }

    pub(crate) fn offer_pending_invite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.covers_lobby() || self.state.read(cx).closing {
            return;
        }
        let Some(invite) = self.pending_invite.take() else {
            return;
        };
        let current = self.state.read(cx).active_party();
        if current.is_some_and(|party| party.same_invite(&invite)) {
            return;
        }
        let hosting = current.map(|party| party.view.is_host());
        self.ask_party(
            crate::party_prompt::Ask::JoinOther { invite, hosting },
            window,
            cx,
        );
    }

    /// Joins `invite`, closing whatever this window was playing on its own.
    pub(crate) fn join_party_now(
        &mut self,
        invite: &str,
        name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), panorama_core::party::transport::InviteError> {
        panorama_core::party::transport::parse_join(invite)?;
        self.leave_party_route(window, cx);
        self.state
            .update(cx, |state, cx| state.join_party(invite, name, cx))?;
        if self.join.open {
            self.close_join(window, cx);
        }
        self.open_party_lobby_as_member(window, cx);
        cx.activate(true);
        window.activate_window();
        Ok(())
    }

    /// `--party-start`: a debug host starts by itself.
    pub(crate) fn starts_party(&self) -> bool {
        self.args.party_start
    }

    /// `--scroll` asked a capture to show more of the page.
    pub(crate) fn capture_scrolls(&self) -> bool {
        !self.args.scroll.is_empty()
    }

    pub(crate) fn playing_film(&self, film_id: &str) -> bool {
        matches!(self.history.current(), Route::Player { id } if id == film_id)
    }

    /// Host: the lobby's pick opens, paused, in the player under the lobby, so Start plays
    /// at once. Another pick of the same film reopens that player on it.
    pub(crate) fn preload_party_film(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.playing_film(&id)
            && let Some(player) = self.open_player()
        {
            player.update(cx, |player, cx| player.restart(cx));
        }
        self.navigate(Route::Player { id }, window, cx);
    }

    pub(crate) fn open_party_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::party_lobby::Side;
        self.join.dismiss();
        let state = self.state.read(cx);
        let Some(party) = state.party.live.as_ref() else {
            return;
        };
        if party.view.is_host() && (party.lobby_selection().is_some() || party.media().is_none()) {
            let selection = self.state.update(cx, |state, _| {
                state.party.live.as_mut()?.take_lobby_selection()
            });
            self.open_party_lobby(
                selection.map_or(Side::HostIdle, Side::Host),
                None,
                window,
                cx,
            );
            return;
        }
        if !party.view.is_host() {
            let Some(media) = party.media() else {
                self.open_party_lobby_as_member(window, cx);
                return;
            };
            let moved_on = state.playback.selection.as_ref().is_none_or(|playing| {
                playing.film.id != media.film_id || playing.video_id != media.video_id
            });
            if state.party_blocked() == Some(crate::party::Blocked::ChooseSource) {
                self.open_player_sources(window, cx);
                return;
            }
            let waiting = party.view.gate == Some(panorama_core::party::Gate::Lobby);
            if moved_on || waiting || state.party_blocked().is_some() {
                self.open_party_lobby_as_member(window, cx);
                self.state
                    .update(cx, |state, cx| state.retry_party_film(cx));
                return;
            }
        }
        let state = self.state.read(cx);
        let Some(id) = state
            .playback
            .selection
            .as_ref()
            .map(|playing| playing.film.id.clone())
        else {
            return;
        };
        self.navigate(Route::Player { id }, window, cx);
        if let Some(player) = self.open_player() {
            player.update(cx, |player, cx| player.open_party_panel(window, cx));
        }
    }

    fn open_player(&self) -> Option<gpui::Entity<routes::player::Player>> {
        let mounted = self.mounted.as_ref()?;
        mounted.view.clone().downcast().ok()
    }

    /// Guest: the player's Sources page, to choose a copy of what the party watches.
    pub(crate) fn open_player_sources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let Some(id) = (state.party.live.as_ref())
            .and_then(|party| party.media())
            .map(|media| media.film_id.clone())
        else {
            return;
        };
        self.navigate(Route::Player { id }, window, cx);
        let keyboard = self.keyboard_navigation;
        if let Some(player) = self.open_player() {
            player.update(cx, |player, cx| {
                player.open_sources_panel(keyboard, window, cx)
            });
        }
    }

    fn read_handoff(&self, cx: &gpui::App) -> Option<String> {
        let state = self.state.read(cx);
        if state.closing {
            return None;
        }
        let services = state.services.as_ref().filter(|s| s.store.is_some())?;
        crate::party::handoff::take(&services.data_dir, std::time::SystemTime::now())
    }

    pub(crate) fn collect_handoff(
        &mut self,
        prompt: Option<&crate::party_prompt::PartyPrompt>,
        cx: &gpui::App,
    ) {
        let Some(link) = self.read_handoff(cx) else {
            return;
        };
        let invite = match crate::opened_link::OpenedLink::parse(&link) {
            Some(crate::opened_link::OpenedLink::Party(invite)) => invite,
            Some(other) => {
                self.pending_link = Some(other);
                return;
            }
            None => return,
        };
        if !prompt.is_some_and(|prompt| prompt.asks_about(&invite))
            && !self
                .state
                .read(cx)
                .active_party()
                .is_some_and(|party| party.same_invite(&invite))
        {
            self.pending_invite = Some(invite);
        }
    }

    fn take_handoff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(link) = self
            .read_handoff(cx)
            .and_then(|link| crate::opened_link::OpenedLink::parse(&link))
        else {
            return;
        };
        self.open_link(link, window, cx);
    }

    /// Acts on a link the system opened Panorama with: joins the party, previews the addon on
    /// the Addons screen (nothing installs until the user says so), or plays the magnet. A
    /// magnet waits while a party plays: it would take the player from under the party.
    /// Plays a magnet link the viewer agreed to, unless a party began while they were asked.
    pub(crate) fn play_magnet(
        &mut self,
        magnet: &crate::opened_link::Magnet,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.read(cx).active_party().is_some() {
            return;
        }
        let Some(selection) = magnet.selection() else {
            return;
        };
        let id = selection.film.id.clone();
        if self.playing_film(&id)
            && let Some(player) = self.open_player()
        {
            player.update(cx, |player, cx| player.restart(cx));
        }
        self.state.update(cx, |state, cx| {
            state.playback.selection = Some(selection);
            cx.notify();
        });
        self.navigate(Route::Player { id }, window, cx);
    }

    pub(crate) fn open_link(
        &mut self,
        link: crate::opened_link::OpenedLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::opened_link::OpenedLink;
        match link {
            OpenedLink::Party(invite) => {
                if let Err(error) = self.join_party_from_invite(&invite, None, window, cx) {
                    crate::debug::log(format!("party join refused: {error}"));
                }
            }
            OpenedLink::Addon(link) => {
                self.state
                    .update(cx, |state, _| state.account.addon_link = Some(link));
                self.navigate(Route::Addons, window, cx);
            }
            OpenedLink::Magnet(magnet) => {
                if self.state.read(cx).active_party().is_some() {
                    crate::debug::log("magnet link ignored during a party".into());
                    return;
                }
                self.ask_party(
                    crate::party_prompt::Ask::PlayMagnet(Box::new(magnet)),
                    window,
                    cx,
                );
            }
        }
        cx.activate(true);
        window.activate_window();
    }

    /// Opens the host's lobby on a file ready to share, shows a friend what only they can
    /// answer about one, and closes a player whose file is out of reach for good.
    fn follow_shared_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::party::Blocked;
        if let Some(selection) = self.state.update(cx, |state, _| state.take_shared_pick()) {
            let side = crate::party_lobby::Side::Host(selection);
            self.open_party_lobby(side, None, window, cx);
        }
        if self.state.update(cx, |state, _| state.take_left_behind()) {
            self.leave_party_route(window, cx);
        }
        let blocked = self.state.read(cx).party_blocked();
        let at_file = matches!(
            self.history.current(),
            Route::Player { id } if crate::party::share::is_shared(id)
        );
        // Closed at once, or what is already loaded would play on.
        if at_file && blocked == Some(Blocked::Stopped) {
            self.leave_party_route(window, cx);
        }
        if self.args.party_accept && blocked == Some(Blocked::Offer) {
            self.state.update(cx, |state, cx| state.party_take_file(cx));
        } else if self.state.read(cx).party_needs_lobby(at_file)
            && self.lobby.is_none()
            && !self.covers_lobby()
        {
            self.open_party_lobby_as_member(window, cx);
        }
        if let Route::Player { id } = self.history.current()
            && self.state.read(cx).lost_shared_file(id)
        {
            self.leave_party_route(window, cx);
            // Says why it ended; there is nothing to go on watching here.
            if self.state.read(cx).party.live.is_some() && self.lobby.is_none() {
                self.open_party_lobby_as_member(window, cx);
            }
        }
    }

    /// Opens what the party (or `--party-play`) asks for once its details are in, and hands a
    /// debug run the host's invite.
    fn follow_party(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.read(cx).closing {
            return;
        }
        if !self.invite_written
            && let Some(path) = self.args.party_invite_file.clone()
            && let Some(invite) =
                self.state
                    .read(cx)
                    .party
                    .live
                    .as_ref()
                    .and_then(|party| match &party.view.role {
                        crate::party::Role::Host { invite, .. } => invite.clone(),
                        crate::party::Role::Member => None,
                    })
        {
            self.invite_written =
                crate::party::handoff::write_private(&path, invite.as_str()).is_ok();
        }
        self.state.update(cx, |state, _| state.tell_party());
        if self
            .prompt
            .as_ref()
            .is_some_and(|prompt| prompt.read(cx).obsolete(self.state.read(cx)))
        {
            let previous = self.prompt.take();
            self.collect_handoff(previous.as_ref().map(|prompt| prompt.read(cx)), cx);
            window.focus(&self.focus, cx);
            self.offer_pending_invite(window, cx);
            if let Some(link) = self.pending_link.take() {
                self.open_link(link, window, cx);
            }
            cx.notify();
        }
        if self.state.read(cx).party_stopped()
            && matches!(self.history.current(), Route::Player { .. })
        {
            self.leave_party_route(window, cx);
            if self.lobby.is_none() {
                self.open_party_lobby_as_member(window, cx);
            }
        }
        self.follow_shared_file(window, cx);
        let Some((film, video_id, pick)) =
            self.state.update(cx, |state, cx| state.take_ready_play(cx))
        else {
            return;
        };
        let browsing = !matches!(self.history.current(), Route::Player { .. })
            && self.lobby.is_none()
            && (self.state.read(cx).party.live.as_ref()).is_some_and(|party| !party.view.is_host());
        if browsing {
            // Until they say yes, the party starts without them.
            self.state
                .read(cx)
                .party_report(panorama_core::party::MemberState::Joining, 0.0, None);
            let ask = crate::party_prompt::Ask::JoinFilm(Box::new((film, video_id, pick)));
            match self.prompt.clone() {
                None => self.ask_party(ask, window, cx),
                Some(prompt) => prompt.update(cx, |prompt, cx| prompt.swap_film(ask, cx)),
            }
            return;
        }
        let id = film.id.clone();
        if *self.history.current() == (Route::Player { id: id.clone() })
            && let Some(player) = self.open_player()
        {
            player.update(cx, |player, cx| player.restart(cx));
        }
        crate::party::trace(|| format!("open film={id}"));
        self.state
            .update(cx, |state, cx| state.launch(film, video_id, None, pick, cx));
        self.navigate(Route::Player { id }, window, cx);
    }
}
