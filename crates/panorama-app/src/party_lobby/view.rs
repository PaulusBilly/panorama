use super::{
    Command, PartyLobby, Readiness, Side, invite,
    source_rows::{self, Choice},
};
use crate::{
    button::{Button, Icon},
    party::{Blocked, Link, PartySync, PartyView},
    theme::typography::CAPTION,
    theme::{
        Theme, caps, focus_ring,
        typography::{BUTTON, LABEL, TypeStyle},
    },
};
use gpui::{
    BoxShadow, ClipboardItem, Context, Div, FocusHandle, Render, SharedString, Stateful, Window,
    div, linear_color_stop, linear_gradient, point, prelude::*, px, relative, svg,
};
use panorama_core::{addons::FilmDetails, party::Gate};
use std::time::{Duration, Instant};

const WIDTH: f32 = 420.0;
const GUTTER: f32 = 28.0;
/// The waiting room's title needs this much room beside the panel.
const TITLE_ROOM: f32 = 360.0;
const ROW: f32 = 44.0;
const TITLE: TypeStyle = TypeStyle {
    size: 24.0,
    weight: 500.0,
    line_height: 1.08,
};
const ROOM_TITLE: TypeStyle = TypeStyle {
    size: 56.0,
    weight: 500.0,
    line_height: 1.0,
};
/// The host runs another version of Panorama.
const MISMATCH: crate::party::EndReason =
    crate::party::EndReason::Bye(panorama_core::party::ByeReason::VersionMismatch);
const SMALL: TypeStyle = TypeStyle {
    size: 12.0,
    ..LABEL
};

/// What the lobby needs from the shell to draw a frame.
#[derive(Clone, Copy)]
struct Look {
    theme: Theme,
    reduced: bool,
    keyboard: bool,
    compact: bool,
}

impl Render for PartyLobby {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_door(cx);
        let look = self
            .shell
            .upgrade()
            .map(|shell| {
                let shell = shell.read(cx);
                Look {
                    theme: shell.theme,
                    reduced: shell.reduced_motion,
                    keyboard: shell.keyboard_navigation,
                    compact: window.viewport_size().height < px(680.),
                }
            })
            .unwrap_or(Look {
                theme: Theme::default(),
                reduced: false,
                keyboard: true,
                compact: window.viewport_size().height < px(680.),
            });
        let now = Instant::now();
        let progress = self.presence.value(now, look.reduced);
        let scrim = self.scrim.value(now, look.reduced);
        let closing = self.exit.is_some();
        if self.presence.moving(now, look.reduced)
            || self.scrim.moving(now, look.reduced)
            || closing
        {
            cx.on_next_frame(window, |lobby, window, cx| {
                let reduced = lobby
                    .shell
                    .upgrade()
                    .is_some_and(|shell| shell.read(cx).reduced_motion);
                match lobby.exit {
                    Some(exit) if !lobby.presence.moving(Instant::now(), reduced) => {
                        let shell = lobby.shell.clone();
                        let id = cx.entity_id();
                        let _ = shell.update(cx, |shell, cx| {
                            shell.finish_party_lobby(id, exit, window, cx)
                        });
                    }
                    _ => cx.notify(),
                }
            });
            window.request_animation_frame();
        }
        let covered = self
            .shell
            .upgrade()
            .is_some_and(|shell| shell.read(cx).covers_lobby());
        if !closing && !covered && !self.root.contains_focused(window, cx) {
            // The player opening under a friend's lobby takes focus; the lobby keeps it.
            cx.defer_in(window, |lobby, window, cx| lobby.root.focus(window, cx));
        }
        let viewport = window.viewport_size();
        let (window_width, window_height) = (f32::from(viewport.width), f32::from(viewport.height));
        let width = window_width.min(WIDTH);
        let party = self.party(cx).cloned();
        let film = self.header_film(cx);
        let title = film.as_ref().map(|film| film.name.clone()).or_else(|| {
            let state = self.state.read(cx);
            Some(state.party.as_ref()?.media()?.title.clone())
        });
        let member = matches!(self.side, Side::Member);
        let room_title = member && window_width - width >= TITLE_ROOM;
        // A friend's player loads under the lobby; the room hides it until the host starts.
        let room = member.then(|| {
            self.waiting_room(
                film.as_ref(),
                title.as_deref().filter(|_| room_title),
                (window_width, window_height),
                width,
                look,
                window,
                cx,
            )
        });
        let finished = self.finished(cx);
        let close = (!finished && self.can_hide(cx)).then(|| {
            Button::round("party-lobby-close", Icon::Close, "Close watch party")
                .compact()
                .focus(&self.close, look.keyboard)
                .tab_stop(!closing)
                .on_click(
                    cx.listener(|lobby, _, window, cx| lobby.act(Command::Escape, window, cx)),
                )
        });
        let head = if self.changing {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .px(px(GUTTER))
                .py(px(16.))
                .child(
                    Button::round("party-source-back", Icon::ArrowLeft, "Back to watch party")
                        .compact()
                        .focus(&self.change, look.keyboard)
                        .tab_stop(!closing)
                        .on_click(cx.listener(|lobby, _, window, cx| {
                            lobby.set_changing(false, window, cx)
                        })),
                )
                .child(TITLE.apply(div()).child("Change source"))
        } else {
            head(title.as_deref().filter(|_| !room_title), close, look.theme)
        };
        let mut body = div().px(px(GUTTER)).flex().flex_col();
        if finished {
            if let Some(reason) = party.as_ref().and_then(|p| p.ended()) {
                body = body.child(LABEL.apply(div()).py(px(20.)).child(if reason == MISMATCH {
                    crate::party::version_mismatch_text(self.update_out(cx))
                } else {
                    crate::party::lobby_ended_text(reason, !member)
                }));
            }
        } else if self.changing {
            body = self.choices(look, window, cx);
        } else {
            if let Some(view) = &party {
                body = body.child(self.people(view, look, cx));
            }
            body = match &self.side {
                Side::Host(_) => body.child(self.source(look, window, cx)),
                Side::HostIdle => body.child(
                    section("Film", None, look.theme, false)
                        .child(
                            LABEL
                                .apply(div())
                                .child("Choose a film to watch with your party."),
                        )
                        .child(self.pick(look, cx, "Choose film")),
                ),
                Side::Member => body.child(self.follow(party.as_ref(), look, window, cx)),
            };
        }
        let footer = (!self.changing).then(|| self.footer(party.as_ref(), look, cx));
        let shift = if look.reduced {
            0.0
        } else {
            24.0 * (1.0 - progress)
        };
        let panel = div()
            .id("party-lobby-drawer")
            .occlude()
            .absolute()
            .top_0()
            .bottom_0()
            .right(px(-shift))
            .w(px(width))
            // Only Windows has caption buttons on this side of the window.
            .pt(px(if cfg!(target_os = "macos") {
                0.0
            } else {
                crate::titlebar::SAFE_TOP
            }))
            .flex()
            .flex_col()
            .bg(look.theme.surface)
            .text_color(look.theme.ink)
            .opacity(progress)
            .shadow(vec![BoxShadow {
                inset: false,
                color: look.theme.shadow.into(),
                offset: point(px(-12.0), px(0.0)),
                blur_radius: px(48.0),
                spread_radius: px(0.0),
            }])
            .child(head.flex_none())
            .child(
                body.id("party-lobby-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(if self.changing {
                        &self.source_scroll
                    } else {
                        &self.scroll
                    }),
            )
            .children(footer);
        let label = if member {
            "Watch party"
        } else {
            "Watch party lobby"
        };
        div()
            .id("party-lobby")
            .absolute()
            .inset_0()
            .occlude()
            .key_context("PanoramaLobby")
            .track_focus(&self.root)
            .role(gpui::Role::Dialog)
            .aria_label(label)
            .on_key_down(
                cx.listener(|lobby, event: &gpui::KeyDownEvent, window, cx| {
                    if lobby.changing && matches!(event.keystroke.key.as_str(), "up" | "down") {
                        lobby.move_source(event.keystroke.key == "up", window, cx);
                    }
                }),
            )
            .on_action(cx.listener(|lobby, _: &super::NextControl, window, cx| {
                lobby.cycle(false, window, cx)
            }))
            .on_action(
                cx.listener(|lobby, _: &super::PreviousControl, window, cx| {
                    lobby.cycle(true, window, cx)
                }),
            )
            .on_action(cx.listener(|lobby, _: &super::CloseLobby, window, cx| {
                lobby.act(Command::Escape, window, cx)
            }))
            .when(!member && !finished, |root| {
                root.child(
                    div()
                        .id("party-lobby-scrim")
                        .absolute()
                        .inset_0()
                        .bg(look.theme.scrim.opacity(0.4))
                        .opacity(scrim)
                        // Clicking beside the panel closes it, like the X.
                        .on_click(cx.listener(|lobby, _, window, cx| {
                            lobby.act(Command::Escape, window, cx)
                        })),
                )
            })
            .when_some(room, |root, room| root.child(room.opacity(scrim)))
            .child(panel)
    }
}

/// The top of the panel: what this is, and the film when nothing else names it.
fn head(title: Option<&str>, close: Option<Button>, theme: Theme) -> Div {
    let name = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            SMALL
                .apply(div())
                .text_color(theme.ink_muted)
                .child("Watch party"),
        )
        .when_some(title, |head, title| {
            head.child(
                TITLE
                    .apply(div())
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(caps(title)),
            )
        });
    div()
        .px(px(GUTTER))
        .pt(px(20.0))
        .pb(px(8.0))
        .flex()
        .items_start()
        .gap(px(12.0))
        .child(name)
        .children(close.map(|close| div().mt(px(-6.0)).mr(px(-8.0)).child(close)))
}

/// The waiting room's title size: as large as 56px, but small enough that its longest word
/// fits `width` whole, since a word broken across lines stops reading as a title.
pub(super) fn room_title_size(title: &str, width: f32) -> f32 {
    // ponytail: uppercase glyphs run up to about 0.8em in this face; measure text if it drifts.
    let longest = title
        .split_whitespace()
        .map(|word| word.chars().count())
        .max();
    let fits = longest.map_or(ROOM_TITLE.size, |chars| width / (chars as f32 * 0.8));
    fits.clamp(TITLE.size, ROOM_TITLE.size)
}

impl PartyLobby {
    /// A friend's full-window wait: the film's art, with its title beside the panel.
    #[allow(clippy::too_many_arguments)]
    fn waiting_room(
        &mut self,
        film: Option<&FilmDetails>,
        title: Option<&str>,
        bounds: (f32, f32),
        panel: f32,
        look: Look,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = look.theme;
        let art = film.and_then(|film| film.background.clone().or_else(|| film.poster.clone()));
        let poster = film.is_some_and(|film| film.background.is_none());
        let image = art.as_ref().and_then(|url| {
            let services = self.state.read(cx).services.clone()?;
            let scale = window.scale_factor();
            let images = self.state.read(cx).images.clone();
            let first = self.art.as_ref() != Some(url);
            images.update(cx, |images, cx| {
                if first {
                    images.prefetch(url.as_str(), bounds, &services, window, cx);
                }
                images.cached(url.as_str(), bounds, scale).or_else(|| {
                    Some(crate::image_cache::CachedImage {
                        image: images.newest(url.as_str())?,
                        loaded: Instant::now() - Duration::from_secs(1),
                        tint: None,
                    })
                })
            })
        });
        self.art = art;
        div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .bg(theme.player_canvas)
            .when_some(image, |room, image| {
                let opacity = crate::film_card::fade_in(&image, look.reduced);
                room.child(crate::hero::cover(image.image, bounds, poster, 1.0).opacity(opacity))
            })
            .child(div().absolute().inset_0().bg(linear_gradient(
                180.0,
                linear_color_stop(theme.canvas.opacity(0.0), 0.35),
                linear_color_stop(theme.canvas.opacity(0.88), 1.0),
            )))
            .when_some(title, |room, title| {
                room.child(
                    div()
                        .absolute()
                        .left(px(56.0))
                        .right(px(panel + 48.0))
                        .bottom(px(48.0))
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .text_color(theme.ink)
                        .child(
                            TypeStyle {
                                size: room_title_size(title, bounds.0 - panel - 104.0),
                                ..ROOM_TITLE
                            }
                            .apply(div())
                            .line_clamp(3)
                            .text_ellipsis()
                            .child(caps(title)),
                        )
                        .when_some(film, |block, film| {
                            block.child(crate::hero::credits(film, 10.0))
                        }),
                )
            })
    }

    fn people(&self, view: &PartyView, look: Look, cx: &mut Context<Self>) -> Div {
        let theme = look.theme;
        let count = view.roster.len();
        let mut section = section(
            "People",
            Some(match count {
                _ if self
                    .state
                    .read(cx)
                    .party
                    .as_ref()
                    .is_some_and(|p| p.reconnecting()) =>
                {
                    "Reconnecting…".to_owned()
                }
                _ if matches!(self.side, Side::HostIdle) => format!("{count} in party"),
                0 => "Connecting…".to_owned(),
                1 if view.is_host() => "Just you so far".to_owned(),
                _ => {
                    let present = view
                        .roster
                        .iter()
                        .filter(|row| {
                            !matches!(
                                row.member.state,
                                panorama_core::party::MemberState::Away
                                    | panorama_core::party::MemberState::Joining
                            )
                        })
                        .count();
                    let ready = view
                        .roster
                        .iter()
                        .filter(|row| super::is_ready(row.member.state))
                        .count();
                    if present < count {
                        format!("{ready} of {present} ready · {} away", count - present)
                    } else {
                        format!("{ready} of {count} ready")
                    }
                }
            }),
            theme,
            true,
        );
        // Whoever waits at the door comes first: they need an answer.
        if self.is_host() {
            for (knock, (admit, turn_away)) in view.knocks.iter().zip(&self.door) {
                section = section.child(self.knock_row(knock, admit, turn_away, look, cx));
            }
        }
        for row in &view.roster {
            section = section.child(
                crate::party::person::row(row, view, false, theme, look.reduced)
                    .flex_none()
                    .when(look.compact, |row| row.min_h(px(36.)).py(px(2.))),
            );
        }
        if self.is_host() {
            let link = invite(Some(view));
            let ready = link.is_some();
            section = section.child(
                div().mt(px(10.0)).flex().child(
                    (if count <= 1 {
                        Button::primary
                    } else {
                        Button::glass
                    })(
                        "party-lobby-copy",
                        match (ready, self.copied) {
                            (false, _) => "Getting invite link…",
                            (true, true) => "Invite link copied",
                            (true, false) => "Copy invite link",
                        },
                    )
                    .leading(if self.copied { Icon::Check } else { Icon::Copy })
                    .disabled(!ready)
                    .focus(&self.copy, look.keyboard)
                    .tab_stop(ready && self.exit.is_none())
                    .on_click(cx.listener(move |lobby, _, _, cx| {
                        if let Some(link) = link.clone() {
                            cx.write_to_clipboard(ClipboardItem::new_string(link));
                            lobby.show_copied(cx);
                        }
                    })),
                ),
            );
            if let Some(code) = view.room_code() {
                section = section.child(self.code_line(code, look, cx));
            }
        }
        section
    }

    /// Someone who used the room code, and the host's answer.
    fn knock_row(
        &self,
        knock: &panorama_core::party::Knock,
        admit: &FocusHandle,
        turn_away: &FocusHandle,
        look: Look,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = look.theme;
        let conn = knock.conn;
        let name: SharedString = knock.name.clone().into();
        div()
            .flex_none()
            .min_h(px(ROW))
            .py(px(4.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(crate::party::person::outside(&knock.name, theme).mr(px(4.0)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        LABEL
                            .apply(div())
                            .text_color(theme.ink)
                            .truncate()
                            .child(name.clone()),
                    )
                    .child(
                        CAPTION
                            .apply(div())
                            .text_color(theme.ink_muted)
                            .child("Wants to join"),
                    ),
            )
            .child(
                Button::primary(
                    SharedString::from(format!("party-lobby-admit-{}", conn.0)),
                    "Let in",
                )
                .compact()
                .aria_label(format!("Let {name} in"))
                .focus(admit, look.keyboard)
                .on_click(cx.listener(move |lobby, _, _, cx| {
                    lobby
                        .state
                        .update(cx, |state, cx| state.party_admit(conn, cx));
                })),
            )
            .child(
                Button::glass(
                    SharedString::from(format!("party-lobby-turn-away-{}", conn.0)),
                    "Turn away",
                )
                .compact()
                .aria_label(format!("Turn {name} away"))
                .focus(turn_away, look.keyboard)
                .on_click(cx.listener(move |lobby, _, _, cx| {
                    lobby
                        .state
                        .update(cx, |state, cx| state.party_turn_away(conn, cx));
                })),
            )
    }

    /// The room code friends can type, and a way to retire it.
    fn code_line(
        &self,
        code: panorama_core::party::code::RoomCode,
        look: Look,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = look.theme;
        div()
            .mt(px(12.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(
                SMALL
                    .apply(div())
                    .text_color(theme.ink_muted)
                    .child("Room code"),
            )
            .child(
                TypeStyle {
                    size: 16.0,
                    ..LABEL
                }
                .apply(div())
                .flex_1()
                .text_color(theme.ink)
                .font_features(gpui::FontFeatures(std::sync::Arc::new(vec![(
                    "tnum".into(),
                    1,
                )])))
                .child(code.display()),
            )
            .child(
                Button::glass("party-lobby-new-code", "New code")
                    .compact()
                    .aria_label("Replace the room code. People already here stay.")
                    .focus(&self.new_code, look.keyboard)
                    .on_click(cx.listener(|lobby, _, _, cx| {
                        lobby.copied = false;
                        lobby.state.update(cx, |state, cx| state.party_new_code(cx));
                    })),
            )
    }

    /// The host's source, and the list to change it.
    fn source(&mut self, look: Look, window: &Window, cx: &mut Context<Self>) -> Div {
        let theme = look.theme;
        let Side::Host(selection) = &self.side else {
            return div();
        };
        let current = source_rows::current(selection);
        let row = div()
            .id("party-lobby-change")
            .role(gpui::Role::Button)
            .aria_label(format!(
                "Change source, currently {}",
                current
                    .as_ref()
                    .map_or("unavailable", |source| source.label.as_str())
            ))
            .cursor_pointer()
            .hover(move |style| style.bg(theme.hover))
            .on_click(cx.listener(|lobby, _, window, cx| lobby.set_changing(true, window, cx)))
            .min_h(px(56.0))
            .px(px(14.0))
            .py(px(10.0))
            .flex()
            .items_center()
            .gap(px(12.0))
            .bg(theme.canvas)
            .when_some(
                current.as_ref().and_then(|c| c.quality.clone()),
                |row, q| {
                    row.child(
                        LABEL
                            .apply(div())
                            .text_size(px(12.0))
                            .line_height(relative(1.0))
                            .px(px(7.0))
                            .py(px(3.0))
                            .border_1()
                            .border_color(theme.rule)
                            .flex_shrink_0()
                            .child(q),
                    )
                },
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        LABEL.apply(div()).truncate().child(
                            current
                                .as_ref()
                                .map_or_else(|| "No source".into(), |c| c.label.clone()),
                        ),
                    )
                    .when_some(current.as_ref().map(|c| c.detail.clone()), |s, detail| {
                        s.child(
                            SMALL
                                .apply(div())
                                .text_color(theme.ink_muted)
                                .line_clamp(2)
                                .text_ellipsis()
                                .child(detail),
                        )
                    }),
            )
            .child(BUTTON.apply(div()).flex_none().child("Change"));
        let row = focus_ring(
            row,
            &self.change,
            theme,
            self.exit.is_none(),
            look.keyboard,
            0.,
            window,
        );
        section("Source", None, theme, false)
            .child(row)
            .child(self.pick(look, cx, "Pick another film"))
    }

    fn pick(&self, look: Look, cx: &mut Context<Self>, label: &'static str) -> Div {
        div().mt(px(12.)).flex().child(
            Button::glass("party-lobby-pick-film", label)
                .compact()
                .focus(&self.pick_film, look.keyboard)
                .tab_stop(self.exit.is_none())
                .on_click(cx.listener(|lobby, _, window, cx| {
                    lobby.act(Command::PickAnotherFilm, window, cx)
                })),
        )
    }

    fn choices(&mut self, look: Look, window: &Window, cx: &mut Context<Self>) -> Div {
        let Side::Host(selection) = &self.side else {
            return div();
        };
        let theme = look.theme;
        let choices = source_rows::choices(selection);
        self.selected_slot = 0;
        let mut list = div().px(px(GUTTER)).pb(px(20.)).child(
            LABEL
                .apply(div())
                .text_color(theme.ink_muted)
                .child("Changing the source reloads the film for everyone."),
        );
        if choices.is_empty() {
            self.sources.clear();
            return list.child(
                LABEL
                    .apply(div())
                    .mt(px(16.))
                    .child("No sources available."),
            );
        }
        let mut enabled = 0;

        let mut slot = 0;
        let mut child = 1;
        for group in choices {
            list = list.child(
                SMALL
                    .apply(div())
                    .pt(px(12.0))
                    .pb(px(4.0))
                    .text_color(theme.ink_muted)
                    .child(group.addon),
            );
            child += 1;
            for choice in group.rows {
                let handle = if choice.disabled {
                    cx.focus_handle().tab_stop(false)
                } else {
                    if choice.selected {
                        self.selected_slot = enabled;
                    }
                    if enabled == self.sources.len() {
                        self.sources.push((cx.focus_handle(), child));
                    }
                    self.sources[enabled].1 = child;
                    enabled += 1;
                    self.sources[enabled - 1].0.clone()
                };
                list = list.child(self.choice(slot, choice, &handle, look, window, cx));
                slot += 1;
                child += 1;
            }
        }
        self.sources.truncate(enabled);
        list
    }

    fn choice(
        &self,
        slot: usize,
        choice: Choice,
        handle: &FocusHandle,
        look: Look,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = look.theme;
        let source = choice.source;
        let enabled = !choice.disabled && !choice.selected;
        let row = div()
            .id(("party-lobby-source", slot))
            .role(gpui::Role::RadioButton)
            .aria_label(choice.label.clone())
            .aria_toggled(if choice.selected {
                gpui::accesskit::Toggled::True
            } else {
                gpui::accesskit::Toggled::False
            })
            .min_h(px(ROW))
            .px(px(14.0))
            .py(px(6.0))
            .flex()
            .items_center()
            .gap(px(12.0))
            .when(choice.selected, |row| row.bg(theme.selected))
            .when(choice.disabled, |row| row.opacity(0.5))
            .when(enabled, |row| {
                row.cursor_pointer()
                    .hover(move |style| style.bg(theme.hover))
                    .on_click(cx.listener(move |lobby, _, window, cx| {
                        lobby.choose_source(source, window, cx)
                    }))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(LABEL.apply(div()).truncate().child(choice.label))
                    .when_some(choice.detail, |text, detail| {
                        text.child(
                            SMALL
                                .apply(div())
                                .text_color(theme.ink_muted)
                                .truncate()
                                .child(detail),
                        )
                    }),
            )
            .when(choice.selected, |row| {
                row.child(svg().path("check.svg").size(px(16.0)).text_color(theme.ink))
            });
        focus_ring(
            row,
            handle,
            theme,
            !choice.disabled && self.exit.is_none(),
            look.keyboard,
            0.0,
            window,
        )
    }

    /// A friend's switches for following the host's subtitles and audio.
    fn follow(
        &self,
        view: Option<&PartyView>,
        look: Look,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let sync = view.map_or_else(|| self.state.read(cx).party_sync(), |view| view.sync);
        let host = view
            .and_then(|view| view.roster.iter().find(|row| row.member.is_host))
            .map_or_else(|| "the host".to_owned(), |row| row.member.name.clone());
        let picked = self
            .state
            .read(cx)
            .party
            .as_ref()
            .and_then(|party| party.host_tracks())
            .and_then(|tracks| tracks.subtitle.as_ref())
            .and_then(|track| track.title.clone().or_else(|| track.language.clone()));
        let subtitles = match (sync.subtitles, picked) {
            (true, Some(track)) => track,
            (true, None) => format!("Match {host}’s subtitles"),
            (false, _) => "Choose your own subtitles".to_owned(),
        };
        let audio = if sync.audio {
            format!("Match {host}’s audio language")
        } else {
            "Choose your own audio track".to_owned()
        };
        section("Follow the host", None, look.theme, false)
            .child(self.switch(
                "party-lobby-subtitles",
                "Subtitles",
                subtitles,
                sync.subtitles,
                &self.subtitles,
                PartySync {
                    subtitles: !sync.subtitles,
                    ..sync
                },
                look,
                window,
                cx,
            ))
            .child(self.switch(
                "party-lobby-audio",
                "Audio language",
                audio,
                sync.audio,
                &self.audio,
                PartySync {
                    audio: !sync.audio,
                    ..sync
                },
                look,
                window,
                cx,
            ))
    }

    #[allow(clippy::too_many_arguments)]
    fn switch(
        &self,
        id: &'static str,
        label: &'static str,
        caption: String,
        on: bool,
        handle: &FocusHandle,
        flipped: PartySync,
        look: Look,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = look.theme;
        let row = div()
            .id(id)
            .role(gpui::Role::Switch)
            .aria_label(label)
            .aria_toggled(if on {
                gpui::accesskit::Toggled::True
            } else {
                gpui::accesskit::Toggled::False
            })
            .h(px(ROW))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .cursor_pointer()
            .on_click(cx.listener(move |lobby, _, _, cx| {
                lobby
                    .state
                    .update(cx, |state, cx| state.set_party_sync(flipped, cx));
            }))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(LABEL.apply(div()).child(label))
                    .child(
                        SMALL
                            .apply(div())
                            .text_color(theme.ink_muted)
                            .truncate()
                            .child(caption),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(36.0))
                    .h(px(20.0))
                    .p(px(2.0))
                    .rounded_full()
                    .flex()
                    .when(on, |track| track.justify_end().bg(theme.accent))
                    .when(!on, |track| track.bg(theme.surface_strong))
                    .child(div().size(px(16.0)).rounded_full().bg(theme.ink)),
            );
        focus_ring(
            row,
            handle,
            theme,
            self.exit.is_none(),
            look.keyboard,
            0.0,
            window,
        )
    }

    /// Whether a newer Panorama is out for this person: `None` until Panorama has checked.
    fn update_out(&self, cx: &gpui::App) -> Option<bool> {
        let updates = &self.state.read(cx).updates;
        if updates.available.is_some() {
            Some(true)
        } else if updates.outcome == Some(crate::updater::Outcome::UpToDate) {
            Some(false)
        } else {
            None
        }
    }

    /// The host turned this person away for an older version, and a newer one is out.
    fn behind(&self, cx: &gpui::App) -> bool {
        let ended = self
            .state
            .read(cx)
            .party
            .as_ref()
            .and_then(|party| party.view.ended());
        ended == Some(MISMATCH) && self.update_out(cx) == Some(true)
    }

    fn footer(&self, view: Option<&PartyView>, look: Look, cx: &mut Context<Self>) -> Div {
        let theme = look.theme;
        let open = self.exit.is_none();
        let readiness = view.map_or_else(Readiness::default, |view| Readiness::of(&view.roster));
        if self.finished(cx) {
            return div()
                .flex()
                .flex_none()
                .justify_end()
                .gap(px(10.))
                .px(px(GUTTER))
                .py(px(16.))
                .border_t_1()
                .border_color(theme.rule)
                .child(
                    Button::glass("party-done", "Done")
                        .focus(&self.leave, look.keyboard)
                        .tab_stop(open)
                        .on_click(cx.listener(|lobby, _, window, cx| {
                            lobby.act(Command::LeaveParty, window, cx)
                        })),
                )
                .when(self.is_host(), |row| {
                    row.child(
                        Button::primary("party-retry-host", "Try again")
                            .focus(&self.start, look.keyboard)
                            .tab_stop(open)
                            .on_click(cx.listener(|lobby, _, _, cx| {
                                lobby
                                    .state
                                    .update(cx, |state, cx| state.start_party(None, cx));
                                lobby.copied = false;
                                lobby.announce(cx);
                                cx.notify();
                            })),
                    )
                })
                .when(self.behind(cx), |row| {
                    row.child(
                        Button::primary("party-lobby-update", "Update")
                            .focus(&self.start, look.keyboard)
                            .tab_stop(open)
                            .on_click(cx.listener(|lobby, _, window, cx| {
                                let _ = lobby
                                    .shell
                                    .update(cx, |shell, cx| shell.open_update(false, window, cx));
                            })),
                    )
                })
                .when_some(
                    self.state
                        .read(cx)
                        .party
                        .as_ref()
                        .and_then(|party| party.rejoin_invite().map(str::to_owned))
                        .filter(|_| !self.behind(cx)),
                    |row, invite| {
                        row.child(
                            Button::primary("party-lobby-rejoin", "Rejoin")
                                .focus(&self.start, look.keyboard)
                                .tab_stop(open)
                                .on_click(cx.listener(move |lobby, _, window, cx| {
                                    let _ = lobby.shell.update(cx, |shell, cx| {
                                        shell.join_party_now(&invite, None, window, cx)
                                    });
                                })),
                        )
                    },
                );
        }
        let status = div()
            .min_w_0()
            .flex()
            .flex_wrap()
            .gap_x(px(4.0))
            .text_color(theme.ink_muted)
            .id("party-lobby-status")
            .role(gpui::Role::Status);
        // Two buttons leave no room for a sentence beside them.
        let stacked = (self.is_host() && view.is_some_and(|view| view.link != Link::Live))
            || self.state.read(cx).party_blocked().is_some()
            || (self.state.read(cx).party.as_ref())
                .is_some_and(|party| party.rejoin_invite().is_some());
        let (status, actions) = match &self.side {
            Side::Host(_) | Side::HostIdle => {
                let live = view.is_some_and(|view| view.link == Link::Live);
                let anyway = readiness.offers_start_anyway();
                let start = Button::primary(
                    "party-lobby-start",
                    if anyway {
                        "Start anyway"
                    } else {
                        "Start watching"
                    },
                )
                .leading(Icon::Play)
                .reduced_motion(look.reduced)
                .focus(&self.start, look.keyboard)
                .tab_stop(open && live && readiness.friends > 0)
                // Nobody to start for yet: the People list says it is just you.
                .disabled(!live || readiness.friends == 0)
                .on_click(cx.listener(move |lobby, _, window, cx| {
                    let command = if anyway {
                        Command::StartAnyway
                    } else {
                        Command::StartWatching
                    };
                    lobby.act(command, window, cx)
                }));
                (
                    host_status(status, view),
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            Button::danger("party-lobby-end", "End party")
                                .focus(&self.leave, look.keyboard)
                                .tab_stop(open)
                                .on_click(cx.listener(|lobby, _, window, cx| {
                                    lobby.act(Command::LeaveParty, window, cx)
                                })),
                        )
                        .when(matches!(self.side, Side::Host(_)), |row| row.child(start)),
                )
            }
            Side::Member => {
                let blocked = self.state.read(cx).party_blocked();
                let fix = blocked.and_then(|blocked| {
                    let label = match blocked {
                        Blocked::SignedOut => "Sign in",
                        Blocked::FilmNotFound | Blocked::SourceFailed => "Try again",
                        Blocked::ChooseSource => "Choose a copy",
                        Blocked::NoAddons => return None,
                    };
                    Some(
                        Button::primary("party-lobby-fix", label)
                            .reduced_motion(look.reduced)
                            .focus(&self.start, look.keyboard)
                            .tab_stop(open)
                            .on_click(cx.listener(move |lobby, _, window, cx| {
                                lobby.fix(blocked, window, cx)
                            })),
                    )
                });
                let line: SharedString = match self.state.read(cx).party_blocked_line() {
                    Some(line) => line.into(),
                    None => member_status(
                        view,
                        self.state
                            .read(cx)
                            .party
                            .as_ref()
                            .is_some_and(|party| party.media().is_some()),
                    ),
                };
                (
                    Some(
                        status
                            .when(blocked.is_some(), |status| status.text_color(theme.ink))
                            .child(div().flex_1().min_w_0().child(line)),
                    ),
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            Button::glass("party-lobby-leave", "Leave party")
                                .focus(&self.leave, look.keyboard)
                                .tab_stop(open)
                                .on_click(cx.listener(|lobby, _, window, cx| {
                                    lobby.act(Command::LeaveParty, window, cx)
                                })),
                        )
                        .children(fix),
                )
            }
        };
        LABEL
            .apply(div())
            .flex_shrink_0()
            .flex()
            .when(stacked, |footer| footer.flex_col())
            .when(!stacked, |footer| footer.items_center())
            .gap(px(12.0))
            .px(px(GUTTER))
            .py(px(16.0))
            .border_t_1()
            .border_color(theme.rule)
            .when(status.is_none(), |footer| footer.justify_end())
            .children(
                status.map(|status| status.when(!stacked, |status| status.flex_1().min_w_0())),
            )
            .child(div().flex().flex_shrink_0().justify_end().child(actions))
    }
}

fn section(title: &'static str, aside: Option<String>, theme: Theme, first: bool) -> Div {
    div()
        .flex_none()
        .py(px(14.0))
        .when(!first, |section| {
            section.border_t_1().border_color(theme.rule)
        })
        .flex()
        .flex_col()
        .child(
            div()
                .mb(px(10.0))
                .flex()
                .items_baseline()
                .justify_between()
                .child(
                    SMALL
                        .apply(div())
                        .text_color(theme.ink_muted)
                        .line_height(relative(1.0))
                        .child(caps(title)),
                )
                .when_some(aside, |head, aside| {
                    head.child(SMALL.apply(div()).text_color(theme.ink).child(aside))
                }),
        )
}

/// Host: only what the People list can't show, the party starting or ending. Who is ready or
/// waiting reads from each person's row, so the footer is just the buttons.
fn host_status(status: Stateful<Div>, view: Option<&PartyView>) -> Option<Stateful<Div>> {
    match view.map(|view| view.link) {
        Some(Link::Starting) => Some(status.child("Starting the party…")),
        Some(Link::Ended(reason)) => {
            Some(status.child(crate::party::lobby_ended_text(reason, true)))
        }
        _ => None,
    }
}

pub(super) fn member_status(view: Option<&PartyView>, has_film: bool) -> SharedString {
    let Some(view) = view else {
        return "You left the party".into();
    };
    let host = view
        .roster
        .iter()
        .find(|row| row.member.is_host)
        .map(|row| row.member.name.clone());
    match (view.link, host) {
        (Link::Ended(reason), _) => crate::party::lobby_ended_text(reason, false).into(),
        (Link::Live, _) if super::host_started(view) => "Opening the film…".into(),
        (Link::Live, Some(host)) if !has_film => format!("{host} is choosing a film").into(),
        (Link::Live, Some(host)) if view.gate.is_some_and(|gate| gate != Gate::Lobby) => {
            format!("{host} is loading the film").into()
        }
        (Link::Live, Some(host)) => format!("Waiting for {host} to start").into(),
        (Link::Knocking, _) => "Waiting for the host to let you in".into(),
        _ => "Joining the party".into(),
    }
}
