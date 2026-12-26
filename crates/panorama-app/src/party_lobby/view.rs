use super::{
    Command, PartyLobby, Readiness, Side, invite,
    source_rows::{self, Choice},
};
use crate::a11y::Spoken;
use crate::theme::Place;
use crate::theme::space;
use crate::ui::choice_row;
use crate::{
    app_state::AppState,
    artwork::{self, Lookup},
    button::{Button, Icon},
    party::{Blocked, Link, PartySync, PartyView},
    theme::typography::CAPTION,
    theme::{
        Theme, focus_ring,
        typography::{DISPLAY, LABEL, SUBHEADING, TITLE, TypeStyle},
    },
};
use gpui::{
    ClipboardItem, Context, Div, FocusHandle, Render, SharedString, Stateful, Window, div,
    linear_color_stop, linear_gradient, prelude::*, px,
};
use panorama_core::{addons::FilmDetails, party::Gate};
use std::time::{Duration, Instant};

const WIDTH: f32 = 420.0;
/// The waiting room's title needs this much room beside the panel.
const TITLE_ROOM: f32 = 360.0;
const ROW: f32 = 44.0;
/// The host runs another version of Panorama.
const MISMATCH: crate::party::EndReason =
    crate::party::EndReason::Bye(panorama_core::party::ByeReason::VersionMismatch);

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
        self.sync_streams(cx);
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
            Some(state.party.live.as_ref()?.media()?.title.clone())
        });
        let episode = self.header_episode(film.as_ref(), cx);
        let member = matches!(self.side, Side::Member);
        let room_title = member && window_width - width >= TITLE_ROOM;
        // A friend's player loads under the lobby; the room hides it until the host starts.
        let room = member.then(|| {
            self.waiting_room(
                film.as_ref(),
                title.as_deref().filter(|_| room_title),
                episode.as_deref(),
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
                .gap(space::MD)
                .px(space::XL)
                .py(space::LG)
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
            head(
                title.as_deref().filter(|_| !room_title),
                episode.as_deref(),
                close,
                look.theme,
            )
        };
        let mut body = div().px(space::XL).flex().flex_col();
        if finished {
            if let Some(reason) = party.as_ref().and_then(|p| p.ended()) {
                body = body.child(
                    LABEL
                        .apply(div())
                        .py(space::LG)
                        .child(if reason == MISMATCH {
                            crate::party::version_mismatch_text(self.update_out(cx))
                        } else {
                            crate::party::lobby_ended_text(reason, !member)
                        }),
                );
            }
        } else if self.changing {
            body = self.choices(look, window, cx);
        } else {
            if let Some(view) = &party {
                body = body.child(self.people(view, look, cx));
            }
            body = match &self.side {
                Side::Host(_) => body.child(self.source(look, window, cx)).children(
                    party
                        .as_ref()
                        .filter(|_| !self.streams.is_empty())
                        .map(|view| self.streaming_to(view, look, window, cx)),
                ),
                Side::HostIdle => body.child(
                    section("Film", None, look.theme, false)
                        .child(
                            LABEL
                                .apply(div())
                                .child("Choose a film to watch with your party."),
                        )
                        .child(self.pick(look, cx, "Choose film"))
                        .children(self.share_error(look, cx)),
                ),
                Side::Member => body
                    .children((self.relay_note(look.theme, cx)).map(|note| note.pb(space::MD)))
                    .child(self.follow(party.as_ref(), look, window, cx))
                    .children(
                        self.passes_on(cx)
                            .map(|on| self.passing_on(on, look, window, cx)),
                    ),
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
            .when(!cfg!(target_os = "macos"), |panel| panel.below_titlebar())
            .flex()
            .flex_col()
            .bg(look.theme.surface)
            .text_color(look.theme.ink)
            .opacity(progress)
            .shadow(crate::theme::elevation::sheet_shadow(look.theme))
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
            .modal()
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
                        .bg(look.theme.scrim.opacity(crate::theme::elevation::DIM_SHEET))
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
fn head(title: Option<&str>, episode: Option<&str>, close: Option<Button>, theme: Theme) -> Div {
    let name = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(space::XS)
        .child(
            CAPTION
                .apply(div())
                .text_color(theme.ink_muted)
                .child("Watch party"),
        )
        .when_some(title, |head, title| {
            head.child(
                TITLE
                    .apply(div())
                    .id("party-lobby-title")
                    .titled(title.to_owned(), 1)
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(crate::ui::film_title(title)),
            )
            .children(episode.map(|episode| {
                LABEL
                    .apply(div())
                    .text_color(theme.ink_muted)
                    .truncate()
                    .child(crate::a11y::said(episode.to_owned()))
            }))
        });
    div()
        .px(space::XL)
        .pt(space::LG)
        .pb(space::SM)
        .flex()
        .items_start()
        .gap(space::MD)
        .child(name)
        // design-system: the close button's own padding, taken back so its glyph meets the corner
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
    let fits = longest.map_or(DISPLAY.size, |chars| width / (chars as f32 * 0.8));
    fits.clamp(TITLE.size, DISPLAY.size)
}

impl PartyLobby {
    /// A friend's full-window wait: the film's art, with its title beside the panel.
    #[allow(clippy::too_many_arguments)]
    fn waiting_room(
        &mut self,
        film: Option<&FilmDetails>,
        title: Option<&str>,
        episode: Option<&str>,
        bounds: (f32, f32),
        panel: f32,
        look: Look,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = look.theme;
        let services = self.state.read(cx).services.clone();
        let still = film.and_then(|film| {
            let title = (film.kind, film.id.as_str());
            let Lookup::Settled(art) = artwork::lookup(title, true, services.as_ref(), cx) else {
                return None;
            };
            let (url, poster) = artwork::stills(art.as_deref(), [Some(film)]).next()?;
            Some((url.clone(), poster))
        });
        let (art, poster) = still.map_or((None, false), |(url, poster)| (Some(url), poster));
        let image = art.as_ref().and_then(|url| {
            let services = services.as_ref()?;
            let scale = window.scale_factor();
            let images = self.state.read(cx).images.clone();
            let first = self.art.as_ref() != Some(url);
            images.update(cx, |images, cx| {
                if first {
                    images.prefetch(url.as_str(), bounds, services, window, cx);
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
                        .gap(space::MD)
                        .text_color(theme.ink)
                        .child(
                            // design-system: the film title shrinks until its longest word fits.
                            TypeStyle {
                                size: room_title_size(title, bounds.0 - panel - 104.0),
                                ..DISPLAY
                            }
                            .apply(div())
                            .id("party-room-title")
                            .titled(title.to_owned(), 1)
                            .line_clamp(3)
                            .text_ellipsis()
                            .child(crate::ui::film_title(title)),
                        )
                        .children(episode.map(|episode| {
                            SUBHEADING
                                .apply(div())
                                .truncate()
                                .child(crate::a11y::said(episode.to_owned()))
                        }))
                        .when_some(film, |block, film| {
                            block.child(crate::hero::credits(film, 10.0, None, true))
                        }),
                )
            })
    }

    fn people(&self, view: &PartyView, look: Look, cx: &mut Context<Self>) -> Div {
        let theme = look.theme;
        let count = view.roster.len();
        let count_text = match count {
            _ if self
                .state
                .read(cx)
                .party
                .live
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
        };
        let mut section = section("People", Some(count_text), theme, true);
        // Whoever waits at the door comes first: they need an answer.
        if self.is_host() {
            for (knock, (admit, turn_away)) in view.knocks.iter().zip(&self.door) {
                section = section.child(self.knock_row(knock, admit, turn_away, look, cx));
            }
        }
        for row in &view.roster {
            section = section.child(
                crate::party::person::row(row, view, None, None, theme, look.reduced)
                    .flex_none()
                    .when(look.compact, |row| row.min_h(px(36.)).py(space::XXS)),
            );
        }
        if self.is_host() {
            let link = invite(Some(view));
            let ready = link.is_some();
            section = section.child(
                div().mt(space::SM).flex().child(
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
            .py(space::XS)
            .flex()
            .items_center()
            .gap(space::SM)
            .child(crate::party::person::outside(&knock.name, theme).mr(space::XS))
            .child(
                div()
                    .id(("party-lobby-knock", conn.0 as usize))
                    .announced(format!("{name} wants to join"))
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
            .mt(space::MD)
            .flex()
            .items_center()
            .gap(space::SM)
            .child(
                CAPTION
                    .apply(div())
                    .text_color(theme.ink_muted)
                    .child("Room code"),
            )
            .child(
                SUBHEADING
                    .apply(div())
                    .id("party-lobby-code")
                    .spoken(format!("Room code {}", code.display()))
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
        if self.shares(cx) {
            // The one source there is: the host's own file.
            let name = selection
                .selected()
                .and_then(|source| source.stream.behavior_hints.filename.clone());
            return section("Video file", None, theme, false)
                .child(
                    LABEL
                        .apply(div())
                        .truncate()
                        .child(name.unwrap_or_else(|| selection.film.name.clone())),
                )
                .child(
                    CAPTION
                        .apply(div())
                        .text_color(theme.ink_muted)
                        .child("Streams to friends from this computer. Keep Panorama open."),
                )
                .children(self.relay_note(theme, cx))
                .child(self.pick(look, cx, "Pick a film instead"))
                .children(self.share_error(look, cx));
        }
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
            .px(space::MD)
            .py(space::SM)
            .flex()
            .items_center()
            .gap(space::MD)
            .bg(theme.canvas)
            .when_some(
                current.as_ref().and_then(|c| c.quality.clone()),
                |row, q| row.child(crate::ui::badge::badge(q)),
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
                            CAPTION
                                .apply(div())
                                .text_color(theme.ink_muted)
                                .line_clamp(2)
                                .text_ellipsis()
                                .child(detail),
                        )
                    }),
            )
            .child(LABEL.apply(div()).flex_none().child("Change"));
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
            .children(self.share_error(look, cx))
    }

    /// Around a shared file: who may not be able to stream it, before anyone presses play.
    fn relay_note(&self, theme: Theme, cx: &Context<Self>) -> Option<Div> {
        let party = self.state.read(cx).party.live.as_ref()?;
        let warning = (party.is_sharing() || party.takes_file())
            .then(|| crate::party::share::relay_warning(&party.view))??;
        Some(
            CAPTION
                .apply(div())
                .text_color(theme.ink_muted)
                .child(warning),
        )
    }

    /// Host: who the shared file streams to, with a way to stop anyone.
    fn streaming_to(
        &self,
        view: &PartyView,
        look: Look,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let rows = self.streams.iter().filter_map(|(id, handle)| {
            let row = view.roster.iter().find(|row| row.member.member_id == *id)?;
            Some((*id, handle, row.member.name.clone(), row.stream?))
        });
        let mut section = section("Stream your video to", None, look.theme, false);
        for (member_id, handle, name, viewer) in rows {
            section = section.child(self.switch(
                SharedString::from(format!("party-lobby-stream-{member_id}")),
                name.into(),
                None,
                viewer.allowed,
                handle,
                move |state, cx| state.party_allow_stream(member_id, !viewer.allowed, cx),
                look,
                window,
                cx,
            ));
        }
        section
    }

    /// Host: why the last picked file could not be shared.
    fn share_error(&self, look: Look, cx: &gpui::App) -> Option<Div> {
        let error = self.state.read(cx).party.live.as_ref()?.share_error()?;
        Some(
            CAPTION
                .apply(div())
                .mt(space::SM)
                .text_color(look.theme.danger)
                .child(
                    div()
                        .id("party-lobby-share-error")
                        .alerted(error.text())
                        .child(error.text()),
                ),
        )
    }

    fn pick(&self, look: Look, cx: &mut Context<Self>, label: &'static str) -> Div {
        let opening = self.opening_file(cx);
        let share = self.may_share.then(|| {
            Button::glass(
                "party-lobby-share",
                if opening {
                    "Opening the file…"
                } else {
                    "Share a video file"
                },
            )
            .compact()
            .disabled(opening)
            .focus(&self.share, look.keyboard)
            .tab_stop(self.exit.is_none() && !opening)
            .on_click(cx.listener(|lobby, _, window, cx| {
                let _ = lobby.shell.update(cx, |shell, cx| {
                    shell.ask_party(crate::party_prompt::Ask::ShareFile, window, cx)
                });
            }))
        });
        div()
            .mt(space::MD)
            .flex()
            .flex_wrap()
            .gap(space::SM)
            .child(
                Button::glass("party-lobby-pick-film", label)
                    .compact()
                    .focus(&self.pick_film, look.keyboard)
                    .tab_stop(self.exit.is_none())
                    .on_click(cx.listener(|lobby, _, window, cx| {
                        lobby.act(Command::PickAnotherFilm, window, cx)
                    })),
            )
            .children(share)
    }

    fn choices(&mut self, look: Look, window: &Window, cx: &mut Context<Self>) -> Div {
        let Side::Host(selection) = &self.side else {
            return div();
        };
        let theme = look.theme;
        let choices = source_rows::choices(selection);
        self.selected_slot = 0;
        let mut list = div().px(space::XL).pb(space::LG).child(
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
                    .mt(space::LG)
                    .child("No sources available."),
            );
        }
        let mut enabled = 0;

        let mut slot = 0;
        let mut child = 1;
        for group in choices {
            list = list.child(
                CAPTION
                    .apply(div())
                    .pt(space::MD)
                    .pb(space::XS)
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
        let row = choice_row::frame(
            div()
                .id(("party-lobby-source", slot))
                .choice(choice.selected)
                .unavailable(choice.disabled)
                .aria_label(choice.label.clone())
                .when_some(choice.detail.clone(), |row, detail| {
                    row.aria_description(detail)
                }),
            choice.selected,
            enabled,
        )
        // Text on the list's own leading edge; the wash reaches past it.
        .mx(-space::MD)
        .px(space::MD)
        .when(choice.disabled, |row| row.opacity(0.5))
        .when(enabled, |row| {
            row.on_click(
                cx.listener(move |lobby, _, window, cx| lobby.choose_source(source, window, cx)),
            )
        })
        .child(choice_row::text(choice.label, choice.detail))
        .child(choice_row::check(choice.selected));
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
            .live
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
                "party-lobby-subtitles".into(),
                "Subtitles".into(),
                Some(subtitles),
                sync.subtitles,
                &self.subtitles,
                move |state, cx| {
                    let subtitles = !sync.subtitles;
                    state.set_party_sync(PartySync { subtitles, ..sync }, cx)
                },
                look,
                window,
                cx,
            ))
            .child(self.switch(
                "party-lobby-audio".into(),
                "Audio language".into(),
                Some(audio),
                sync.audio,
                &self.audio,
                move |state, cx| {
                    let audio = !sync.audio;
                    state.set_party_sync(PartySync { audio, ..sync }, cx)
                },
                look,
                window,
                cx,
            ))
    }

    /// A friend's choice to hand the host's file on to the others.
    fn passing_on(&self, on: bool, look: Look, window: &Window, cx: &mut Context<Self>) -> Div {
        section("Help the host", None, look.theme, false).child(self.switch(
            "party-lobby-pass-on".into(),
            "Pass the video on".into(),
            Some(crate::party::share::PASS_ON.to_owned()),
            on,
            &self.pass_on,
            move |state, cx| state.set_party_passes_on(!on, cx),
            look,
            window,
            cx,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn switch(
        &self,
        id: SharedString,
        label: SharedString,
        caption: Option<String>,
        on: bool,
        handle: &FocusHandle,
        flip: impl Fn(&mut AppState, &mut Context<AppState>) + 'static,
        look: Look,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = look.theme;
        let row = div()
            .id(id)
            .role(gpui::Role::Switch)
            .aria_label(label.clone())
            .aria_toggled(crate::a11y::toggled(on))
            .when_some(caption.clone(), |row, caption| {
                row.aria_description(caption)
            })
            .flex_none()
            .min_h(px(ROW))
            .flex()
            .items_center()
            .justify_between()
            .gap(space::LG)
            .cursor_pointer()
            .on_click(cx.listener(move |lobby, _, _, cx| {
                lobby.state.update(cx, |state, cx| flip(state, cx));
            }))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(LABEL.apply(div()).truncate().child(label))
                    .children(caption.map(|caption| {
                        CAPTION
                            .apply(div())
                            .text_color(theme.ink_muted)
                            .line_clamp(3)
                            .text_ellipsis()
                            .child(caption)
                    })),
            )
            .child(crate::ui::switch(on));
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
    pub(super) fn behind(&self, cx: &gpui::App) -> bool {
        let ended = self
            .state
            .read(cx)
            .party
            .live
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
                .gap(space::SM)
                .px(space::XL)
                .py(space::LG)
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
                        .live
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
            .gap_x(space::XS)
            .text_color(theme.ink_muted)
            .id("party-lobby-status");
        // Two buttons leave no room for a sentence beside them.
        let stacked = (self.is_host() && view.is_some_and(|view| view.link != Link::Live))
            || self.state.read(cx).party_blocked().is_some()
            || (self.state.read(cx).party.live.as_ref())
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
                        .gap(space::SM)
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
                        Blocked::FilmNotFound
                        | Blocked::SourceFailed
                        | Blocked::NoDirect
                        | Blocked::FileFailed => "Try again",
                        Blocked::Offer => "Connect and watch",
                        Blocked::Stopped => "Ask again",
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
                            .live
                            .as_ref()
                            .is_some_and(|party| party.media().is_some()),
                    ),
                };
                (
                    Some(
                        status
                            .when(blocked.is_some(), |status| status.text_color(theme.ink))
                            .announced(line.clone())
                            .child(div().flex_1().min_w_0().child(line)),
                    ),
                    div()
                        .flex()
                        .items_center()
                        .gap(space::SM)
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
            .gap(space::MD)
            .px(space::XL)
            .py(space::LG)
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
        .py(space::MD)
        .when(!first, |section| {
            section.border_t_1().border_color(theme.rule)
        })
        .flex()
        .flex_col()
        .child(crate::ui::section_header::group(title, aside.map(Into::into)).mb(space::SM))
}

/// Host: only what the People list can't show, the party starting or ending. Who is ready or
/// waiting reads from each person's row, so the footer is just the buttons.
fn host_status(status: Stateful<Div>, view: Option<&PartyView>) -> Option<Stateful<Div>> {
    match view.map(|view| view.link) {
        Some(Link::Starting) => Some(
            status
                .announced("Starting the party…")
                .child("Starting the party…"),
        ),
        Some(Link::Ended(reason)) => {
            let text = crate::party::lobby_ended_text(reason, true);
            Some(status.announced(text).child(text))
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
