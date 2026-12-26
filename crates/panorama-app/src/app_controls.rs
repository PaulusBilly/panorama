use super::*;

impl AppShell {
    /// Open a fresh sign-in form above all route chrome.
    pub fn open_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu.set_open(false);
        gpui_component::Theme::update(cx, |theme| theme.colors.caret = self.theme.ink.into());
        if self.login.is_none() {
            let shell = cx.weak_entity();
            let state = self.state.clone();
            self.login = Some(cx.new(|cx| LoginDialog::new(shell, state, window, cx)));
        }
        cx.notify();
    }
    /// Open or close the account popup; from the keyboard, focus its row.
    pub(crate) fn open_menu(
        &mut self,
        event: &gpui::ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu.toggle();
        if self.menu.open && matches!(event, gpui::ClickEvent::Keyboard(_)) {
            self.menu.focus_first(window, cx);
        }
        cx.notify();
    }
    pub(crate) fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .state
            .read(cx)
            .services
            .as_ref()
            .is_some_and(|s| !s.device.get().quit_on_close)
        {
            window.minimize_window();
        } else {
            self.request_quit(false, window, cx);
        }
    }

    pub(crate) fn finish_quit(
        &mut self,
        restart: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if restart {
            let crate::updater::Install::Ready(ready) = &self.state.read(cx).updates.install else {
                return;
            };
            if !crate::updater::apply_after_exit(ready) {
                self.state.update(cx, |state, _| {
                    state.updates.install = crate::updater::Install::Failed;
                });
                self.open_update(false, window, cx);
                return;
            }
        }
        crate::playback::window::quit(self.state.clone(), cx);
    }

    /// A dialog above the lobby holds the focus.
    pub(crate) fn covers_lobby(&self) -> bool {
        self.login.is_some() || self.prompt.is_some() || self.update_dialog.is_some()
    }
    pub fn finish_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompt.is_none() {
            self.collect_handoff(None, cx);
        }
        self.login = None;
        if self.prompt.is_none() {
            self.sidebar.account.focus(window, cx);
        }
        self.offer_pending_invite(window, cx);
        cx.notify();
    }

    /// The host's lobby for the party just started, before `selection` plays.
    pub fn open_party_lobby_as_host(
        &mut self,
        selection: crate::playback::selection::PlaybackSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let side = crate::party_lobby::Side::Host(Box::new(selection));
        self.open_party_lobby(side, None, window, cx);
    }

    /// The lobby of the party this window just joined. The host's film opens under it and
    /// shows once the host starts the party.
    pub fn open_party_lobby_as_member(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_party_lobby(crate::party_lobby::Side::Member, None, window, cx);
    }

    /// `--open-party-lobby`: a made-up party over the current route, for captures.
    pub(crate) fn open_party_lobby_preview(
        &mut self,
        host: bool,
        alone: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = match self.history.current() {
            Route::Film { id, .. } => id.clone(),
            _ => String::new(),
        };
        let Some(film) =
            crate::fixtures::details(&id).or_else(|| crate::fixtures::films().into_iter().next())
        else {
            return;
        };
        let mut view = crate::party_lobby::preview(host);
        if self.args.party_preview.as_deref() == Some("ended") {
            view.link = crate::party::Link::Ended(if host {
                crate::party::EndReason::Failed(
                    panorama_core::party::transport::TransportError::Timeout,
                )
            } else {
                crate::party::EndReason::Bye(panorama_core::party::ByeReason::HostLeft)
            });
        }
        if alone {
            view.roster.retain(|row| row.member.is_host);
        }
        let shared = matches!(
            self.args.party_preview.as_deref(),
            Some("sharing" | "offer")
        )
        .then(crate::party::share::preview)
        .flatten();
        let film = match &shared {
            Some((_, selection)) if !host => selection.film.clone(),
            _ => film,
        };
        self.state.update(cx, |state, _| {
            let mut party = crate::party::Party::preview(view);
            if let Some((info, _)) = &shared {
                party.preview_shared(*info);
            }
            if !host {
                party.preview_film(&film);
            }
            state.party.live = Some(party);
        });
        let side = if let Some((_, selection)) = shared.filter(|_| host) {
            crate::party_lobby::Side::Host(Box::new(selection))
        } else if host {
            crate::party_lobby::Side::Host(Box::new(
                crate::playback::selection::PlaybackSelection {
                    video_id: film.id.clone(),
                    film: film.clone(),
                    groups: crate::fixtures::player_groups().into(),
                    source: crate::playback::selection::SourceRef {
                        group: 0,
                        stream: 4,
                    },
                    start: crate::playback::selection::StartMode::Restart,
                    meta_base: None,
                    subtitles: Vec::new(),
                    late_subtitles: None,
                },
            ))
        } else {
            crate::party_lobby::Side::Member
        };
        self.open_party_lobby(side, Some(film), window, cx);
        if host
            && self.args.open_panel == Some(routes::player::panel::PanelId::Sources)
            && let Some(lobby) = self.lobby.as_ref()
        {
            lobby.update(cx, |lobby, cx| lobby.set_changing(true, window, cx));
        }
    }

    pub(crate) fn open_party_lobby(
        &mut self,
        side: crate::party_lobby::Side,
        film: Option<panorama_core::addons::FilmDetails>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu.set_open(false);
        let shell = cx.weak_entity();
        let state = self.state.clone();
        if self.lobby.is_none() {
            self.lobby_back = window.focused(cx);
        }
        self.lobby =
            Some(cx.new(|cx| {
                crate::party_lobby::PartyLobby::new(shell, state, side, film, window, cx)
            }));
        cx.notify();
    }

    /// After leaving from the lobby: a friend's player, opened under it, closes too.
    pub(crate) fn leave_party_route(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Route::Player { id } = self.history.current().clone() {
            if let Some(host) = &self.state.read(cx).playback.host {
                host.send(crate::playback::host::Command::Stop);
            }
            self.back_to_film(id, window, cx);
        }
    }

    pub(crate) fn finish_party_lobby(
        &mut self,
        id: gpui::EntityId,
        exit: crate::party_lobby::Exit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .lobby
            .as_ref()
            .is_none_or(|current| current.entity_id() != id)
        {
            return;
        }
        self.lobby = None;
        // The host closed the film while this lobby was still fading out.
        if exit == crate::party_lobby::Exit::Started && self.state.read(cx).party_stopped() {
            return self.open_party_lobby_as_member(window, cx);
        }
        let back = self
            .lobby_back
            .take()
            .filter(|_| exit == crate::party_lobby::Exit::Hide);
        if !self.covers_lobby() {
            window.focus(back.as_ref().unwrap_or(&self.focus), cx);
        }
        if exit == crate::party_lobby::Exit::Choose {
            self.open_player_sources(window, cx);
        }
        cx.notify();
    }
}
