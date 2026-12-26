use super::*;
use crate::a11y::Spoken;
use crate::debug::settle::{self, Step};

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::artwork::next_frame();
        crate::series_directors::next_frame();
        let testing = self.test.is_some();
        // Video is drawn under the window's content, so nothing may be painted over it.
        let player = testing || matches!(self.history.current(), Route::Player { .. });
        if player != self.player_transparent {
            self.player_transparent = player;
            // The player fades the traffic lights with its chrome; other routes always show them.
            if !player {
                crate::window_controls::set_opacity(window, 1.0);
            }
            window.set_background_appearance(if player {
                gpui::WindowBackgroundAppearance::Transparent
            } else {
                gpui::WindowBackgroundAppearance::Opaque
            });
            gpui_component::Theme::update(cx, |theme| {
                theme.colors.background = self
                    .theme
                    .canvas
                    .opacity(if player { 0.0 } else { 1.0 })
                    .into()
            });
        }
        let now = Instant::now();
        // A trailer handed on lives while its zoom runs, either way, while its film page shows, and
        // on the card it shrank back onto until that card's caption has returned.
        let keep = match (&self.zoom, self.history.current()) {
            (Some(zoom), _) => Some(zoom.card.film.id.clone()),
            (None, Route::Film { id, .. }) => Some(id.clone()),
            _ => (self.state.read(cx).catalog.quiet.as_ref())
                .filter(|quiet| quiet.active())
                .map(|quiet| quiet.id().to_owned()),
        };
        crate::trailer_preview::Handoff::settle(keep.as_deref(), window, cx);
        if self.viewport != window.viewport_size() {
            self.viewport = window.viewport_size();
            self.dismiss_popovers(window, cx);
        }
        let moving = !self.reduced_motion && (self.menu.moving(false) || self.join.moving(false));
        let real_playback =
            self.args.play_file.is_some() || self.args.play_url.is_some() || self.args.play_torrent;
        let playback_ready = match &self.test {
            Some(test) => test.read(cx).capture_ready(),
            None => {
                !real_playback
                    || self
                        .state
                        .read(cx)
                        .playback
                        .shell
                        .as_ref()
                        .is_some_and(|player| player.capture_ready)
            }
        };
        let capture_waiting = self.screenshot.is_some() && !self.capture_scheduled;
        let settling = self.settling(cx);
        crate::debug::frames::note(
            "shell",
            &[
                ("menu", self.menu.moving(false)),
                ("join", self.join.moving(false)),
                ("capture", capture_waiting),
                ("zoom", self.zoom.is_some()),
                (
                    "quiet",
                    (self.state.read(cx).catalog.quiet.as_ref())
                        .is_some_and(crate::zoom::Quiet::active),
                ),
            ],
        );
        let loading = self.state.read(cx).images.read(cx).loading();
        let least = if self.args.live {
            settle::LIVE
        } else if real_playback || testing {
            settle::LIMIT
        } else {
            std::time::Duration::ZERO
        };
        let step = match capture_waiting {
            true => self.settle.drawn(
                now.duration_since(self.launched),
                least,
                playback_ready && !moving,
                settling || loading,
            ),
            false => Step::Sleep,
        };
        if let Step::Look(after) = step {
            self.settle.timer = Some(cx.spawn(async move |shell, cx| {
                cx.background_executor().timer(after).await;
                let _ = shell.update(cx, |shell, cx| {
                    shell.settle.quiet();
                    cx.notify();
                });
            }));
        }
        if moving || step == Step::Draw || settling {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            window.request_animation_frame();
        }
        if step == Step::Capture
            && let Some(path) = self.screenshot.take()
        {
            self.capture_scheduled = true;
            debug::screenshot::schedule(window, cx, path, self.outcome.clone(), self.state.clone());
        }
        // A dialog covers the page for a screen reader too.
        let covered = self.sources.is_some()
            || self.lobby.is_some()
            || self.login.is_some()
            || self.update_dialog.is_some()
            || self.prompt.is_some();
        let body = div()
            .id("page")
            .role(gpui::Role::Main)
            .covered(covered)
            .absolute()
            .inset_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .children(self.mounted.as_ref().filter(|_| !testing).map(|mounted| {
                div()
                    .id(("route", mounted.id))
                    .flex_1()
                    .min_h_0()
                    .child(mounted.view.clone())
            }));
        let view = crate::home_layout::ViewSettings {
            theme: self.theme,
            keyboard: self.keyboard_navigation,
            reduced: self.reduced_motion,
            active: self.login.is_none(),
            width: f32::from(window.viewport_size().width),
            height: f32::from(window.viewport_size().height),
        };
        let route = self.history.current();
        let account = self.state.read(cx).account.status.clone();
        let update = self.state.read(cx).updates.available.is_some();
        let in_party = self.state.read(cx).active_party().is_some();
        let sidebar = (route.has_sidebar() && !testing).then(|| {
            self.sidebar.render(
                route.destination(),
                &account,
                crate::sidebar::SidebarStatus {
                    account_menu: self.menu.open,
                    update_open: self.update_dialog.is_some(),
                    join: self.join.open,
                    in_party,
                    update,
                    addon_trouble: self.state.read(cx).account.stream_trouble,
                },
                view,
                window,
                cx,
            )
        });
        let menu = self.menu.visible(self.reduced_motion).then(|| {
            let anchor = crate::sidebar::avatar_bounds(window.viewport_size());
            self.menu.render(view, &account, anchor, window, cx)
        });
        let pill = (!player && self.lobby.is_none())
            .then(|| self.state.read(cx).active_party())
            .flatten()
            .map(|party| {
                let label = party.pill_label();
                div()
                    .absolute()
                    .top(px(crate::titlebar::SAFE_TOP + 6.0))
                    .right(px(24.0))
                    .child(
                        crate::button::Button::glass("party-pill", label)
                            .leading(crate::button::Icon::Users)
                            .compact()
                            .focus(&self.party_pill, self.keyboard_navigation)
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.open_party_panel(window, cx)
                            })),
                    )
            });
        let join = self
            .join
            .visible(self.reduced_motion)
            .then(|| self.join_popover(view, window, cx));
        div()
            .id("panorama-shell")
            .relative()
            .size_full()
            .when(!player, |shell| shell.bg(self.theme.canvas))
            .text_color(self.theme.ink)
            .font(assets::font())
            .font_features(gpui::FontFeatures(std::sync::Arc::new(vec![(
                "kern".into(),
                1,
            )])))
            .when(capture_waiting, |shell| {
                let outcome = self.outcome.clone();
                shell.child(
                    gpui::canvas(
                        move |_, window, cx| {
                            if let Err(error) = debug::check_default_font(window) {
                                let _ = outcome.send(Err(error));
                                cx.quit();
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size(px(0.0)),
                )
            })
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|shell, event: &KeyDownEvent, window, cx| {
                if shell.state.read(cx).closing {
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key == "q"
                    && (event.keystroke.modifiers.platform || event.keystroke.modifiers.control)
                    && !event.keystroke.modifiers.alt
                    && !event.keystroke.modifiers.shift
                {
                    shell.request_quit(false, window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if crate::routes::player::pointer::is_sentinel(event) {
                    // The idle-pointer hide key: consumed here, seen by nothing else.
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if let Route::Player { id } = shell.history.current()
                    && shell.lobby.is_none()
                    && shell.prompt.is_none()
                    && shell.update_dialog.is_none()
                    && let Some(player) = shell.mounted.as_ref().and_then(|mounted| {
                        mounted
                            .view
                            .clone()
                            .downcast::<routes::player::Player>()
                            .ok()
                    })
                {
                    let id = id.clone();
                    let action = player.update(cx, |player, cx| player.key_down(event, window, cx));
                    let handled = action.is_some();
                    if let Some(crate::routes::player::keyboard::KeyAction::Close) = action
                        && !shell.ask_before_closing_film(window, cx)
                    {
                        if let Some(host) = &shell.state.read(cx).playback.host {
                            host.send(crate::playback::host::Command::Stop);
                        }
                        if window.is_fullscreen() {
                            window.toggle_fullscreen();
                        }
                        shell.back_to_film(id, window, cx);
                    }
                    if handled {
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                }
                if navigation::moves_focus(&event.keystroke) {
                    shell.keyboard_navigation = true;
                }
                cx.notify();
            }))
            .on_key_down(cx.listener(Self::key_down))
            .on_scroll(cx.listener(|shell, _, window, cx| {
                if shell.menu.open || shell.join.open {
                    shell.dismiss_popovers(window, cx);
                    cx.notify();
                }
            }))
            .on_any_mouse_down(
                cx.listener(|shell, event: &gpui::MouseDownEvent, window, cx| {
                    shell.keyboard_navigation = false;
                    cx.notify();
                    match event.button {
                        gpui::MouseButton::Navigate(_) if shell.test.is_some() => {
                            shell.stop_playback_test(cx)
                        }
                        gpui::MouseButton::Navigate(NavigationDirection::Back) => {
                            shell.back(window, cx)
                        }
                        gpui::MouseButton::Navigate(NavigationDirection::Forward) => {
                            shell.forward(window, cx)
                        }
                        _ => return,
                    }
                    cx.stop_propagation();
                }),
            )
            .child(body)
            .children(self.test.clone())
            .children(sidebar)
            .children(pill)
            .when(self.menu.open, |shell| shell.child(self.menu.catcher(cx)))
            .children(menu)
            .when(self.join.open, |shell| shell.child(self.join_catcher(cx)))
            .children(join)
            .children(self.zoom.as_ref().map(|zoom| {
                let images = self.state.read(cx).images.clone();
                images.update(cx, |images, _| images.drawing(&zoom.card.image));
                zoom.render(window.viewport_size(), self.theme, window, cx)
            }))
            // On macOS the strip only drags the window, and sits under the dialogs and the
            // lobby so it can't take their top edge.
            .when(
                cfg!(target_os = "macos") && !window.is_fullscreen(),
                |shell| {
                    shell.child(
                        self.titlebar
                            .render(self.theme, self.keyboard_navigation, window),
                    )
                },
            )
            .when_some(self.sources.clone(), |shell, sheet| shell.child(sheet))
            .when_some(self.lobby.clone(), |shell, lobby| shell.child(lobby))
            .when_some(self.login.clone(), |shell, login| shell.child(login))
            .when_some(self.update_dialog.clone(), |shell, dialog| {
                shell.child(dialog)
            })
            .when_some(self.prompt.clone(), |shell, prompt| shell.child(prompt))
            // Elsewhere it holds the window buttons, so it goes above every layer, which all
            // keep their content below it (`below_titlebar`), and the buttons always work.
            .when(
                !cfg!(target_os = "macos") && !window.is_fullscreen(),
                |shell| {
                    shell.child(
                        self.titlebar
                            .render(self.theme, self.keyboard_navigation, window),
                    )
                },
            )
            .when(self.state.read(cx).closing, |shell| {
                shell.child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(self
                            .theme
                            .scrim
                            .opacity(crate::theme::elevation::DIM_DIALOG))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child("Closing Panorama…"),
                )
            })
    }
}
