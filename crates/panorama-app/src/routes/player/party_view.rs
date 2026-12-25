//! The watch party in the player: its panel page, and a toast for what others do.
use super::{
    Player,
    panel_widgets::{INSET, detail, group, slot},
    time::format_time,
    widgets::{focus_theme, tabular},
};
use crate::theme::space;
use crate::{
    button::{Button, Icon},
    party::{
        EndReason, GuestCopy, HeardHealth, Link, Party, PartyHealth, PartySync, PartyView, Role,
        RosterRow, person::Watching,
    },
    playback::selection::{PlaybackSelection, SourceRef},
    theme::{Theme, Typography, focus_ring},
};
use gpui::{
    AnyElement, ClipboardItem, Div, Entity, SharedString, Subscription, Window, div, prelude::*, px,
};
use panorama_core::party::{
    ByeReason, Gate, HostSettings, MAX_MEMBERS, MemberState, Notice, NoticeKind, PartyMedia,
    SoundMatch, SourceHealth, SourceTrouble, TimelineOffset, transport::PathKind,
};
use panorama_mpv::SoundProblem;
use std::time::{Duration, Instant};

/// The party page's scroll handle, after the Subtitles tab page.
pub(super) const PARTY_SCROLL: usize = 5;
const TOAST_FOR: Duration = Duration::from_secs(3);
const TOAST_FADE: Duration = Duration::from_millis(200);
const TOAST_QUEUE: usize = 3;
/// Knocks shown at once: as many as the host lets wait.
const DOOR_ROWS: usize = 4;

/// What the player remembers about the party between frames.
#[derive(Default)]
pub(super) struct PartyUi {
    /// The newest notice already shown, so a notice toasts once.
    seen: Option<Instant>,
    /// Whether notices before this player opened have been skipped.
    primed: bool,
    /// The party was started here, and its invite goes to the clipboard once it is ready.
    /// A party started from the lobby was copied there, so a film opening later leaves the
    /// clipboard alone.
    copy_pending: bool,
    /// The host's source switches already seen, so each toasts once.
    switches: Option<u32>,
    /// Knocks already toasted, so each toasts once.
    knocks: Vec<panorama_core::party::ConnId>,
    /// Host: whose switch each row under "Stream your video to" is.
    streams: Vec<u32>,
    ended: bool,
    /// The link to the host dropped and is being retried: a banner stays up until it is back.
    reconnecting: bool,
    toast: Option<(SharedString, Instant)>,
    /// What happened while a toast was up, so none goes unread.
    queued: std::collections::VecDeque<SharedString>,
    /// The row last scrolled to for the keyboard, so the wheel can still move away from it.
    revealed: std::cell::Cell<Option<usize>>,
    /// Member: the copy asked about on the Sources page, and the host's media it was asked for.
    pub(super) ask: Option<(SourceRef, PartyMedia, panorama_core::party::ReleaseMetadata)>,
    /// Host: show each person's streaming figures under their name.
    pub(super) figures: bool,
}

/// How the rows of [`People`] are drawn, set by the panel around them.
#[derive(Clone, Copy, Default)]
struct Look {
    theme: Theme,
    watching: Watching,
    compact: bool,
    reduced: bool,
}

/// Everyone in the party. The one view that follows their figures, so a new one draws nothing
/// while this list isn't on screen.
pub(super) struct People {
    state: Entity<crate::app_state::AppState>,
    look: Look,
    _health: Subscription,
}

impl People {
    pub(super) fn new(
        state: Entity<crate::app_state::AppState>,
        cx: &mut gpui::Context<Self>,
    ) -> Self {
        let health = state.read(cx).party_health.clone();
        Self {
            _health: cx.observe(&health, |_, _, cx| cx.notify()),
            state,
            look: Look::default(),
        }
    }
}

impl Render for People {
    fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let look = self.look;
        let theme = look.theme;
        let state = self.state.read(cx);
        let health = &state.party_health.read(cx).0;
        let view = state.party.as_ref().map(|party| &party.view);
        let rows = view.into_iter().flat_map(|view| {
            view.roster.iter().map(|person| {
                let health = health.get(&person.member.member_id).copied();
                let watching = Some(look.watching);
                div().flex_none().px(INSET).child(
                    crate::party::person::row(person, view, health, watching, theme, look.reduced)
                        .when(look.compact, |row| row.min_h(px(37.)).py(space::XXS)),
                )
            })
        });
        div().flex_none().flex().flex_col().children(rows)
    }
}

impl Player {
    /// Turns new party notices into the toast, and copies a host's invite once it exists.
    pub(super) fn sync_party(&mut self, cx: &mut gpui::Context<Self>) {
        let state = self.state.read(cx);
        let Some(party) = &state.party else {
            self.party_ui = PartyUi::default();
            return;
        };
        let view = &party.view;
        let mut toast = None;
        if let Some(entry) = view.notices.last()
            && self.party_ui.seen.is_none_or(|seen| entry.at > seen)
        {
            self.party_ui.seen = Some(entry.at);
            if self.party_ui.primed {
                toast = Some(if view.measured_apart(&entry.notice) {
                    "Your copy is a different length. See Playback offset.".into()
                } else {
                    notice_text(&entry.notice)
                });
            }
        }
        self.party_ui.primed = true;
        if let Some(knock) = view
            .knocks
            .iter()
            .find(|knock| !self.party_ui.knocks.contains(&knock.conn))
        {
            toast = Some(format!(
                "{} wants to join. Open Watch party to let them in.",
                knock.name
            ));
        }
        let knocks: Vec<_> = view.knocks.iter().map(|knock| knock.conn).collect();
        // A row's buttons belong to whoever waits in it: when someone else moves into the
        // row, its old handles go, so a focused "Let in" never lets in the next person.
        for at in 0..DOOR_ROWS {
            if knocks.get(at) != self.party_ui.knocks.get(at) {
                for slot in [slot::PARTY_DOOR + at * 2, slot::PARTY_DOOR + at * 2 + 1] {
                    self.focus.pool[slot] = cx.focus_handle();
                }
            }
        }
        self.party_ui.knocks = knocks;
        let streams: Vec<_> = streams(view).map(|(id, ..)| id).collect();
        for at in 0..MAX_MEMBERS - 1 {
            if streams.get(at) != self.party_ui.streams.get(at) {
                self.focus.pool[slot::PARTY_STREAMS + at] = cx.focus_handle();
            }
        }
        self.party_ui.streams = streams;
        if self.party_ui.copy_pending
            && let Some(link) = view.share_link()
        {
            self.party_ui.copy_pending = false;
            if self.args.party_preview.is_none() {
                cx.write_to_clipboard(ClipboardItem::new_string(link));
            }
            toast = Some("Invite link copied. Send it to your friends.".into());
        }
        if self
            .party_ui
            .switches
            .is_some_and(|seen| party.switches() > seen)
        {
            let host = view
                .roster
                .iter()
                .find(|row| row.member.is_host)
                .map_or("The host", |row| row.member.name.as_str());
            toast = Some(format!("{host} switched the source"));
        }
        self.party_ui.switches = Some(party.switches());
        // Reconnecting is not an end: the panel says so, and a party that comes back can still
        // end later.
        let reconnecting = party.reconnecting();
        if reconnecting && !self.party_ui.reconnecting {
            // What others did before the link dropped is stale now; the banner says what holds.
            toast = None;
            self.party_ui.toast = None;
            self.party_ui.queued.clear();
        }
        self.party_ui.reconnecting = reconnecting;
        match view.ended() {
            Some(EndReason::Reconnecting) => {}
            Some(reason) if !self.party_ui.ended => {
                self.party_ui.ended = true;
                toast = Some(party.ended_text(reason).into());
            }
            Some(_) => {}
            None => self.party_ui.ended = false,
        }
        let now = Instant::now();
        let showing = (self.party_ui.toast.as_ref())
            .is_some_and(|(_, at)| now.duration_since(*at) < TOAST_FOR);
        if let Some(text) = toast {
            self.party_ui.queued.push_back(text.into());
            if self.party_ui.queued.len() > TOAST_QUEUE {
                self.party_ui.queued.pop_front();
            }
        }
        if !showing && let Some(next) = self.party_ui.queued.pop_front() {
            self.party_ui.toast = Some((next, now));
        }
    }

    /// A message of the player's own about the party, such as a control the host keeps.
    pub(super) fn party_toast_now(&mut self, text: &'static str) {
        self.party_ui.toast = Some((text.into(), Instant::now()));
    }

    pub(super) fn party_toast_moving(&self, now: Instant) -> bool {
        !self.party_ui.queued.is_empty()
            || (self.party_ui.toast.as_ref())
                .is_some_and(|(_, at)| now.duration_since(*at) < TOAST_FOR)
    }

    /// The toast at the top centre: it fades in, holds, then fades out. It never takes clicks.
    pub(super) fn party_toast(&self, theme: Theme, reduced: bool, now: Instant) -> Option<Div> {
        let in_party_panel = self.panels.active() == Some(super::panel::PanelId::Party);
        if in_party_panel && (self.party_ui.reconnecting || self.party_ui.ended) {
            return None;
        }
        if self.party_ui.reconnecting {
            return Some(self.party_reconnecting(theme, reduced));
        }
        let (text, at) = self.party_ui.toast.as_ref()?;
        let elapsed = now.duration_since(*at);
        if elapsed >= TOAST_FOR {
            return None;
        }
        let opacity = if reduced {
            1.0
        } else {
            let enter = (elapsed.as_secs_f32() / TOAST_FADE.as_secs_f32()).min(1.0);
            let exit = ((TOAST_FOR - elapsed).as_secs_f32() / TOAST_FADE.as_secs_f32()).min(1.0);
            enter.min(exit)
        };
        let rise = if reduced { 0.0 } else { 6.0 * (1.0 - opacity) };
        Some(
            div()
                .absolute()
                .top(px(84.0 - rise))
                .left_0()
                .right(if in_party_panel {
                    px(super::panel_view::DETAIL_WIDTH + 20.)
                } else {
                    px(0.)
                })
                .flex()
                .justify_center()
                .opacity(opacity)
                .child(
                    div()
                        .id("party-toast")
                        .role(gpui::Role::Status)
                        .aria_label(text.clone())
                        .max_w(px(420.0))
                        .px(space::LG)
                        .py(space::SM)
                        .rounded_full()
                        .bg(theme.player_canvas.opacity(0.88))
                        .border_1()
                        .border_color(theme.ink.opacity(0.12))
                        .label()
                        .text_color(theme.ink)
                        .truncate()
                        .child(text.clone()),
                ),
        )
    }

    /// Held at the top while the link to the host is retried, so the player says why the
    /// party stopped steering it.
    fn party_reconnecting(&self, theme: Theme, reduced: bool) -> Div {
        let text = "Reconnecting to the party…";
        div()
            .absolute()
            .top(px(84.0))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("party-reconnecting")
                    .role(gpui::Role::Status)
                    .aria_label(text)
                    .max_w(px(420.0))
                    .px(space::LG)
                    .py(space::SM)
                    .flex()
                    .items_center()
                    .gap(space::SM)
                    .rounded_full()
                    .bg(theme.player_canvas.opacity(0.88))
                    .border_1()
                    .border_color(theme.ink.opacity(0.12))
                    .label()
                    .text_color(theme.ink)
                    .child(crate::party::person::spinner(0, theme, reduced))
                    .child(div().truncate().child(text)),
            )
    }

    /// The body of the Watch party page: a way in when there is no party, else who is
    /// watching and how, the invite and the way out, then the host's switches.
    pub(super) fn party_body(
        &self,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let helper = |text: SharedString| detail(text, theme);
        let body = div()
            .id("player-party-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scrolls[PARTY_SCROLL])
            .flex()
            .flex_col()
            .pb(space::SM);
        let view = self
            .state
            .read(cx)
            .party
            .as_ref()
            .map(|party| party.view.clone());
        let Some(view) = view else {
            return body
                .child(
                    helper(
                        "Invite friends to watch in sync. Everyone streams from \
                         their own addons."
                            .into(),
                    )
                    .pt(space::LG),
                )
                .child(actions().child(self.party_button(
                    Button::primary("party-start", "Start a party").leading(Icon::Users),
                    slot::PARTY_PRIMARY,
                    keyboard,
                    |player, _, cx| {
                        player.party_ui.copy_pending = true;
                        player
                            .state
                            .update(cx, |state, cx| state.start_party(None, cx))
                    },
                    cx,
                )))
                .into_any_element();
        };
        let host = view.is_host();
        if let Some(reason) = view.ended().or(self
            .party_ui
            .reconnecting
            .then_some(EndReason::Reconnecting))
        {
            let rejoin = self
                .state
                .read(cx)
                .party
                .as_ref()
                .and_then(|party| party.rejoin_invite().map(str::to_owned));
            let reconnecting = reason == EndReason::Reconnecting;
            let party = self.state.read(cx).party.as_ref();
            let ended = party.map(|party| party.ended_text(reason));
            let status = div()
                .px(INSET)
                .pt(space::LG)
                .pb(space::SM)
                .flex()
                .items_start()
                .gap(space::SM)
                .label()
                .text_color(theme.ink)
                .when(reconnecting, |status| {
                    status.child(div().pt(space::XS).child(crate::party::person::spinner(
                        0,
                        theme,
                        self.reduced,
                    )))
                })
                .child(div().flex_1().min_w_0().child(ended.unwrap_or_default()));
            let rejoin = rejoin.map(|invite| {
                self.party_button(
                    Button::primary("party-rejoin", "Rejoin"),
                    slot::PARTY_PRIMARY,
                    keyboard,
                    move |player, window, cx| {
                        let shell = player.shell.clone();
                        let invite = invite.clone();
                        let _ = shell.update(cx, |shell, cx| {
                            shell.join_party_now(&invite, None, window, cx)
                        });
                    },
                    cx,
                )
            });
            // While it reconnects the party is still there to leave; once it ended, Done only
            // clears this page.
            let close = if reconnecting {
                Button::danger(
                    "party-close",
                    if host { "End party" } else { "Leave party" },
                )
            } else {
                Button::glass("party-close", "Done")
            };
            return body
                .child(status)
                .child(actions().children(rejoin).child(self.party_button(
                    close,
                    slot::PARTY_EXIT,
                    keyboard,
                    |player, _, cx| player.state.update(cx, |state, cx| state.leave_party(cx)),
                    cx,
                )))
                .into_any_element();
        }
        let mut row = actions();
        if host {
            let ready = view.share_link().is_some();
            row = row.child(
                self.party_button(
                    Button::glass(
                        "party-copy",
                        if ready {
                            "Copy invite link"
                        } else {
                            "Getting invite link…"
                        },
                    )
                    .leading(Icon::Copy)
                    .disabled(!ready),
                    slot::PARTY_PRIMARY,
                    keyboard,
                    |player, _, cx| player.copy_invite(cx),
                    cx,
                ),
            );
        }
        row = row.child(self.party_button(
            Button::danger(
                "party-leave",
                if host { "End party" } else { "Leave party" },
            ),
            slot::PARTY_EXIT,
            keyboard,
            |player, window, cx| {
                let shell = player.shell.clone();
                let _ = shell.update(cx, |shell, cx| shell.leave_or_ask(window, cx));
            },
            cx,
        ));
        let summary = waiting_text(&view, self.model.paused).unwrap_or_else(|| status_line(&view));
        let compact = window.viewport_size().height < px(680.);
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap(space::MD)
            .px(INSET)
            .pt(if compact { space::SM } else { space::MD })
            .pb(space::SM)
            .child(
                div()
                    .flex_none()
                    .caption()
                    .text_color(theme.ink.opacity(0.72))
                    .child(format!("PEOPLE · {}", view.roster.len())),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .body()
                    .text_color(theme.ink.opacity(0.88))
                    .child(summary),
            );
        let play_on = self
            .stall_button(keyboard, cx)
            .map(|button| actions().flex_none().pb(space::SM).child(button));
        let section = |title| {
            group(title, theme).when(compact, |g| g.mt(space::XS).pt(space::SM).pb(space::XXS))
        };
        // Whoever waits at the door comes first: they need an answer.
        let door = view
            .knocks
            .iter()
            .take(if host { DOOR_ROWS } else { 0 })
            .enumerate()
            .map(|(at, knock)| self.knock_row(at, knock, theme, keyboard, cx))
            .collect::<Vec<_>>();
        let door_rows = door.len();
        self.people.update(cx, |people, _| {
            people.look = Look {
                theme,
                watching: Watching {
                    figures: host && self.party_ui.figures,
                },
                compact,
                reduced: self.reduced,
            }
        });
        let mut people = body.pb_0().children(door).child(self.people.clone());
        // The controls scroll with the people: they can't all fit, and whoever the party waits
        // for must not be squeezed out by switches.
        let code = view.room_code().filter(|_| host);
        let above = door_rows + 1;
        // The host's own file has no offset to set and nothing to match.
        let shared = (self.state.read(cx).party.as_ref()).is_some_and(Party::takes_file);
        let controls = if host {
            self.host_control_row(code.is_some(), streams(&view).count(), window)
        } else {
            self.guest_control_row(shared, window)
        };
        self.reveal_focused(controls.map(|row| above + row), keyboard);
        if !host {
            let sync = view.sync;
            people = people.pb(space::SM);
            if !shared {
                people = people
                    .child(section("Playback offset"))
                    .child(self.offset_controls(
                        // Once sound finds another cut, its own warning says more.
                        view.different_length && view.sound != SoundMatch::DifferentCut,
                        theme,
                        keyboard,
                        window,
                        cx,
                    ))
                    .child(self.sound_controls(&view, theme, keyboard, window, cx));
            }
            people = people
                .child(section("Follow the host"))
                .child(self.checkbox(
                    "party-follow-subtitles",
                    slot::PARTY_FOLLOW_SUBTITLES,
                    "Subtitles",
                    sync.subtitles,
                    false,
                    theme,
                    keyboard,
                    window,
                    move |player, cx| {
                        player.set_party_sync(
                            PartySync {
                                subtitles: !sync.subtitles,
                                ..sync
                            },
                            cx,
                        )
                    },
                    cx,
                ))
                .child(self.checkbox(
                    "party-follow-audio",
                    slot::PARTY_FOLLOW_AUDIO,
                    "Audio language",
                    sync.audio,
                    false,
                    theme,
                    keyboard,
                    window,
                    move |player, cx| {
                        player.set_party_sync(
                            PartySync {
                                audio: !sync.audio,
                                ..sync
                            },
                            cx,
                        )
                    },
                    cx,
                ))
                .child(helper(
                    if view.anyone_controls {
                        "Everyone can play, pause and seek."
                    } else {
                        "Only the host can play, pause and seek."
                    }
                    .into(),
                ))
                .child(section("If you stall"))
                .child(self.checkbox(
                    "party-no-wait",
                    slot::PARTY_NO_WAIT,
                    "Don’t wait for me",
                    view.no_wait,
                    false,
                    theme,
                    keyboard,
                    window,
                    {
                        let on = !view.no_wait;
                        move |player, cx| {
                            player
                                .state
                                .update(cx, |state, cx| state.set_party_no_wait(on, cx))
                        }
                    },
                    cx,
                ))
                .child(helper(
                    "The party plays on and you catch up. Lasts until the next film.".into(),
                ));
            let party = self.state.read(cx).party.as_ref();
            if let Some(on) = party.and_then(Party::passes_on) {
                people = people
                    .child(section("Help the host"))
                    .child(self.checkbox(
                        "party-pass-on",
                        slot::PARTY_PASS_ON,
                        "Pass the video on",
                        on,
                        false,
                        theme,
                        keyboard,
                        window,
                        move |player, cx| {
                            player
                                .state
                                .update(cx, |state, cx| state.set_party_passes_on(!on, cx))
                        },
                        cx,
                    ))
                    .child(helper(crate::party::share::PASS_ON.into()));
            }
        }
        if let Role::Host { settings, .. } = &view.role {
            let settings = *settings;
            if let Some(code) = code {
                people = people
                    .child(section("Room code"))
                    .child(self.code_line(code, theme, keyboard, cx));
            }
            for (at, (member_id, name, allowed)) in streams(&view).enumerate() {
                if at == 0 {
                    people = people.child(section("Stream your video to"));
                }
                people = people.child(self.checkbox(
                    ("party-stream", member_id),
                    slot::PARTY_STREAMS + at,
                    name.to_owned(),
                    allowed,
                    false,
                    theme,
                    keyboard,
                    window,
                    move |player, cx| {
                        player.state.update(cx, |state, cx| {
                            state.party_allow_stream(member_id, !allowed, cx)
                        })
                    },
                    cx,
                ));
            }
            people = people
                .pb(space::SM)
                .child(section("Host controls"))
                .child(self.checkbox(
                    "party-wait",
                    slot::PARTY_WAIT,
                    "Wait for everyone",
                    settings.wait_for_everyone,
                    false,
                    theme,
                    keyboard,
                    window,
                    move |player, cx| {
                        player.set_party_settings(
                            HostSettings {
                                wait_for_everyone: !settings.wait_for_everyone,
                                ..settings
                            },
                            cx,
                        )
                    },
                    cx,
                ))
                .child(helper(
                    "Pause for up to 30 seconds while others catch up.".into(),
                ))
                .child(self.checkbox(
                    "party-through-one",
                    slot::PARTY_THROUGH_ONE,
                    "Keep playing if one person stalls",
                    settings.play_through_one,
                    !settings.wait_for_everyone,
                    theme,
                    keyboard,
                    window,
                    move |player, cx| {
                        player.set_party_settings(
                            HostSettings {
                                play_through_one: !settings.play_through_one,
                                ..settings
                            },
                            cx,
                        )
                    },
                    cx,
                ))
                .child(helper(
                    "The party still pauses if two people stall at once, or you do.".into(),
                ))
                .child(self.checkbox(
                    "party-control",
                    slot::PARTY_CONTROL,
                    "Let everyone control playback",
                    settings.anyone_controls,
                    false,
                    theme,
                    keyboard,
                    window,
                    move |player, cx| {
                        player.set_party_settings(
                            HostSettings {
                                anyone_controls: !settings.anyone_controls,
                                ..settings
                            },
                            cx,
                        )
                    },
                    cx,
                ))
                .child(self.checkbox(
                    "party-lend",
                    slot::PARTY_SOUND,
                    "Let friends play on my debrid",
                    settings.lend,
                    false,
                    theme,
                    keyboard,
                    window,
                    move |player, cx| {
                        player.set_party_settings(
                            HostSettings {
                                lend: !settings.lend,
                                ..settings
                            },
                            cx,
                        )
                    },
                    cx,
                ))
                .child(helper(
                    "For friends whose own accounts can't play your source. They stream on \
                     your account, so they count toward its limits."
                        .into(),
                ))
                .child(self.checkbox(
                    "party-figures",
                    slot::PARTY_FIGURES,
                    "Show streaming details",
                    self.party_ui.figures,
                    false,
                    theme,
                    keyboard,
                    window,
                    |player, cx| {
                        player.party_ui.figures = !player.party_ui.figures;
                        cx.notify();
                    },
                    cx,
                ))
                .when_some(host_sound_text(&view, self.deaf()), |section, text| {
                    section.child(helper(text.into()))
                });
        }
        let people = div()
            .relative()
            .flex()
            .flex_col()
            .min_h_0()
            .child(people)
            .when(
                super::panel_view::more_below(&self.scrolls[PARTY_SCROLL]),
                |people| people.child(super::panel_view::bottom_fade(theme).h(px(14.))),
            );
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .child(header)
            .children(play_on)
            .child(people)
            .child(
                row.flex_none()
                    .border_t_1()
                    .border_color(theme.ink.opacity(0.13))
                    .py(if compact { space::SM } else { space::MD })
                    .when(host, |b| b.justify_between())
                    .when(!host, |b| b.justify_end()),
            )
            .into_any_element()
    }

    /// Which row below the people holds the guest's focused control.
    fn guest_control_row(&self, shared: bool, window: &Window) -> Option<usize> {
        GUEST_CONTROLS.iter().find_map(|slot| {
            let focused = self.focus.pool[*slot].is_focused(window);
            focused.then(|| guest_row(*slot, shared)).flatten()
        })
    }

    /// Which row below the people holds the host's focused control. A room code adds its own
    /// heading and row above the switches, and so do the friends a video streams to.
    fn host_control_row(&self, code: bool, streams: usize, window: &Window) -> Option<usize> {
        let at = |slot: usize| self.focus.pool[slot].is_focused(window);
        let first_stream = if code { 2 } else { 0 };
        let switches = first_stream + if streams > 0 { streams + 1 } else { 0 };
        if let Some(row) = (0..streams).find(|row| at(slot::PARTY_STREAMS + row)) {
            Some(first_stream + 1 + row)
        } else if at(slot::PARTY_NEW_CODE) {
            Some(1)
        } else if at(slot::PARTY_WAIT) {
            Some(switches + 1)
        } else if at(slot::PARTY_THROUGH_ONE) {
            Some(switches + 3)
        } else if at(slot::PARTY_CONTROL) {
            Some(switches + 5)
        } else if at(slot::PARTY_SOUND) {
            Some(switches + 6)
        } else if at(slot::PARTY_FIGURES) {
            Some(switches + 8)
        } else {
            None
        }
    }

    /// Brings the control in `row` into view as the keyboard reaches it.
    fn reveal_focused(&self, row: Option<usize>, keyboard: bool) {
        let row = row.filter(|_| keyboard);
        if self.party_ui.revealed.replace(row) != row
            && let Some(row) = row
        {
            self.scrolls[PARTY_SCROLL].scroll_to_item(row);
        }
    }

    /// Guest: sets this copy apart from the host's, for copies that run ahead or behind.
    fn offset_controls(
        &self,
        different_length: bool,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let offset = self.guest_copy(cx).map(|copy| copy.offset);
        let matching = (self.state.read(cx).party.as_ref()).is_some_and(|party| party.matching());
        let now = offset.unwrap_or_default();
        let steps = OFFSET_STEPS
            .iter()
            .enumerate()
            .map(|(index, (label, spoken, step))| {
                let next = step.map_or_else(TimelineOffset::default, |step| now.stepped(step));
                let enabled = offset.is_some() && next != now;
                let button = div()
                    .id(("party-offset", index))
                    .role(gpui::Role::Button)
                    .aria_label(*spoken)
                    .flex_1()
                    .h(px(34.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .label()
                    .font_features(tabular())
                    .bg(theme.ink.opacity(0.1))
                    .when(!enabled, |button| button.opacity(0.45))
                    .when(enabled, |button| {
                        button
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.ink.opacity(0.15)))
                            .on_click(cx.listener(move |player, _, _, cx| {
                                player
                                    .state
                                    .update(cx, |state, cx| state.set_party_offset(next, cx));
                                cx.notify();
                            }))
                    })
                    .child(*label);
                focus_ring(
                    button,
                    &self.focus.pool[slot::PARTY_OFFSET + index],
                    focus_theme(theme),
                    enabled,
                    keyboard,
                    0.0,
                    window,
                )
            });
        let hint = "Behind the others? Press +. Ahead of them? Press \u{2212}.";
        div()
            .flex_none()
            .child(
                div()
                    .px(INSET)
                    .flex()
                    .items_center()
                    .gap(space::XXS)
                    .child(
                        div()
                            .id("party-offset-value")
                            .role(gpui::Role::Status)
                            .aria_label(format!("Playback offset {}", offset_text(now)))
                            .w(px(68.))
                            .flex_none()
                            .body()
                            .font_features(tabular())
                            .text_color(theme.ink)
                            .child(offset_text(now)),
                    )
                    .children(steps),
            )
            // While sound sets the offset, its own line below says where things stand.
            .when(!matching, |section| {
                section.child(detail(hint, theme).pt(space::SM))
            })
            .when(different_length, |section| {
                section.child(
                    detail(
                        "Your copy is a different length, so scenes may drift.",
                        theme,
                    )
                    .when(matching, |text| text.pt(space::SM))
                    .text_color(theme.danger),
                )
            })
    }

    /// Guest: matching this copy by how it sounds, what that found, and the way back to it
    /// after setting the offset by hand.
    fn sound_controls(
        &self,
        view: &PartyView,
        theme: Theme,
        keyboard: bool,
        window: &Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let matching = (self.state.read(cx).party.as_ref()).is_some_and(|party| party.matching());
        let line = sound_line(matching, view.sound, self.deaf(), self.guest_copy(cx));
        div()
            .flex_none()
            .child(self.checkbox(
                "party-match-sound",
                slot::PARTY_SOUND,
                "Match by sound",
                matching,
                false,
                theme,
                keyboard,
                window,
                move |player, cx| player.set_party_matching(!matching, cx),
                cx,
            ))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .child(
                        detail(line.text.clone(), theme)
                            .id("party-sound-status")
                            .role(gpui::Role::Status)
                            .aria_label(line.text)
                            .flex_1()
                            .min_w_0()
                            .when(line.warns, |text| text.text_color(theme.danger)),
                    )
                    .children(line.button.map(|button| {
                        div()
                            .flex_none()
                            .pr(INSET)
                            .pb(space::SM)
                            .child(self.party_button(
                                Button::glass("party-sound-again", button.label()),
                                slot::PARTY_SOUND_AGAIN,
                                keyboard,
                                move |player, _, cx| {
                                    match button {
                                        SoundButton::UseNow => player
                                            .state
                                            .update(cx, |state, cx| state.use_likely_match(cx)),
                                        _ => player.set_party_matching(true, cx),
                                    }
                                },
                                cx,
                            ))
                    })),
            )
    }

    /// Why the player can't listen, or what `--party-sound` pretends.
    fn deaf(&self) -> Option<SoundProblem> {
        match self.args.party_sound.as_deref() {
            Some("passthrough") => Some(SoundProblem::Passthrough),
            Some("unsupported") => Some(SoundProblem::Unsupported),
            _ => self.model.deaf,
        }
    }

    fn set_party_matching(&mut self, on: bool, cx: &mut gpui::Context<Self>) {
        self.state
            .update(cx, |state, cx| state.set_party_matching(on, cx));
        cx.notify();
    }

    /// Shows the Sources page, for a guest asked to choose a copy.
    pub fn open_sources_panel(
        &mut self,
        keyboard: bool,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.keyboard_active |= keyboard;
        self.show_panel(super::panel::PanelId::Sources, window, cx);
    }

    fn set_party_settings(&mut self, settings: HostSettings, cx: &mut gpui::Context<Self>) {
        self.state
            .update(cx, |state, cx| state.set_party_settings(settings, cx));
    }

    fn set_party_sync(&mut self, sync: PartySync, cx: &mut gpui::Context<Self>) {
        self.state
            .update(cx, |state, cx| state.set_party_sync(sync, cx));
    }

    /// Shows the Watch party page, as the sidebar's Watch party asks.
    pub fn open_party_panel(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        self.show_panel(super::panel::PanelId::Party, window, cx);
    }

    /// "Waiting for <name>" while the party holds everyone for someone else.
    pub(super) fn party_waiting(&self, cx: &gpui::App) -> Option<String> {
        if self.panels.active() == Some(super::panel::PanelId::Party) {
            return None;
        }
        waiting_text(&self.state.read(cx).party.as_ref()?.view, self.model.paused)
    }

    /// The way out of a stall that waiting won't mend for long: a host goes on without the
    /// friends it waits for, a friend whose source is too slow picks a lighter one.
    pub(super) fn stall_button(
        &self,
        keyboard: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Button> {
        let party = self.state.read(cx).party.as_ref()?;
        // The host's own file is the only copy there is.
        if !party.view.behind || party.takes_file() {
            return self.play_on_button(keyboard, cx);
        }
        Some(self.party_button(
            Button::glass("party-lighter", "Choose a lighter copy"),
            slot::PARTY_PLAY_ON,
            keyboard,
            |player, window, cx| player.show_panel(super::panel::PanelId::Sources, window, cx),
            cx,
        ))
    }

    /// Host: lets the party go on without the friends it waits for.
    fn play_on_button(&self, keyboard: bool, cx: &mut gpui::Context<Self>) -> Option<Button> {
        let party = self.state.read(cx).party.as_ref()?;
        (party.view.is_host() && party.view.can_play_on).then(|| {
            self.party_button(
                Button::glass("party-play-on", "Play without them"),
                slot::PARTY_PLAY_ON,
                keyboard,
                |player, _, cx| player.state.update(cx, |state, cx| state.party_play_on(cx)),
                cx,
            )
        })
    }

    /// Someone who used the room code, and the host's answer.
    fn knock_row(
        &self,
        at: usize,
        knock: &panorama_core::party::Knock,
        theme: Theme,
        keyboard: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let conn = knock.conn;
        let name: SharedString = knock.name.clone().into();
        div()
            .flex_none()
            .px(INSET)
            .min_h(px(44.))
            .py(space::XS)
            .flex()
            .items_center()
            .gap(space::SM)
            .child(crate::party::person::outside(&knock.name, theme).mr(space::XS))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .label()
                            .text_color(theme.ink)
                            .truncate()
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .caption()
                            .text_color(theme.ink.opacity(0.72))
                            .child("Wants to join"),
                    ),
            )
            .child(
                self.party_button(
                    Button::primary(
                        SharedString::from(format!("party-admit-{}", conn.0)),
                        "Let in",
                    )
                    .aria_label(format!("Let {name} in")),
                    slot::PARTY_DOOR + at * 2,
                    keyboard,
                    move |player, _, cx| {
                        player
                            .state
                            .update(cx, |state, cx| state.party_admit(conn, cx))
                    },
                    cx,
                ),
            )
            .child(
                self.party_button(
                    Button::glass(
                        SharedString::from(format!("party-turn-away-{}", conn.0)),
                        "Turn away",
                    )
                    .aria_label(format!("Turn {name} away")),
                    slot::PARTY_DOOR + at * 2 + 1,
                    keyboard,
                    move |player, _, cx| {
                        player
                            .state
                            .update(cx, |state, cx| state.party_turn_away(conn, cx))
                    },
                    cx,
                ),
            )
    }

    /// The room code friends can type, and a way to retire it.
    fn code_line(
        &self,
        code: panorama_core::party::code::RoomCode,
        theme: Theme,
        keyboard: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        div()
            .flex_none()
            .px(INSET)
            .pb(space::XS)
            .flex()
            .items_center()
            .justify_between()
            .gap(space::MD)
            .child(
                div()
                    .subheading()
                    .font_features(tabular())
                    .text_color(theme.ink)
                    .child(code.display()),
            )
            .child(
                self.party_button(
                    Button::glass("party-new-code", "New code")
                        .aria_label("Replace the room code. People already here stay."),
                    slot::PARTY_NEW_CODE,
                    keyboard,
                    |player, _, cx| {
                        player
                            .state
                            .update(cx, |state, cx| state.party_new_code(cx))
                    },
                    cx,
                ),
            )
    }

    fn copy_invite(&mut self, cx: &mut gpui::Context<Self>) {
        let link = self
            .state
            .read(cx)
            .party
            .as_ref()
            .and_then(|party| party.view.share_link());
        if let Some(link) = link {
            cx.write_to_clipboard(ClipboardItem::new_string(link));
            self.party_toast_now("Invite link copied");
            cx.notify();
        }
    }

    /// One of the page's buttons, wired to the player and its keyboard slot.
    fn party_button(
        &self,
        button: Button,
        slot: usize,
        keyboard: bool,
        on_press: impl Fn(&mut Player, &mut Window, &mut gpui::Context<Player>) + 'static,
        cx: &mut gpui::Context<Self>,
    ) -> Button {
        button
            .compact()
            .reduced_motion(self.reduced)
            .focus(&self.focus.pool[slot], keyboard)
            .on_click(cx.listener(move |player, _, window, cx| {
                on_press(player, window, cx);
                cx.notify();
            }))
    }
}

/// The offset buttons: what each shows, what it is called, and how far it moves, or `None` for
/// back to nothing.
const OFFSET_STEPS: [(&str, &str, Option<i32>); 5] = [
    ("\u{2212}1s", "Earlier by 1 second", Some(-1_000)),
    ("\u{2212}0.1s", "Earlier by 0.1 seconds", Some(-100)),
    ("+0.1s", "Later by 0.1 seconds", Some(100)),
    ("+1s", "Later by 1 second", Some(1_000)),
    ("Reset", "Reset playback offset", None),
];

/// An offset as signed seconds: "+1.3 s", "\u{2212}0.4 s", "0.0 s".
fn offset_text(offset: TimelineOffset) -> String {
    let sign = match offset.millis() {
        0 => "",
        millis if millis < 0 => "\u{2212}",
        _ => "+",
    };
    format!("{sign}{:.1} s", offset.seconds().abs())
}

/// What the page says about matching by sound.
struct SoundLine {
    text: SharedString,
    warns: bool,
    button: Option<SoundButton>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum SoundButton {
    /// Listens afresh after a different cut.
    CheckAgain,
    /// Gives up an offset set by hand.
    Automatic,
    /// Takes a likely offset without waiting for more of the film to agree.
    UseNow,
}

impl SoundButton {
    fn label(self) -> &'static str {
        match self {
            Self::CheckAgain => "Check again",
            Self::Automatic => "Use automatic",
            Self::UseNow => "Use it now",
        }
    }
}

/// A guest's line under "Match by sound".
fn sound_line(
    matching: bool,
    sound: SoundMatch,
    deaf: Option<SoundProblem>,
    copy: Option<&GuestCopy>,
) -> SoundLine {
    let say = |text: &str| SoundLine {
        text: text.to_owned().into(),
        warns: false,
        button: None,
    };
    if !matching {
        return say(
            "Compares your sound with the host's and sets the offset for you. \
             Your audio stays on this computer.",
        );
    }
    if sound == SoundMatch::DifferentCut {
        return SoundLine {
            warns: true,
            button: Some(SoundButton::CheckAgain),
            ..say("Different cut, so matching stopped. Set the offset by hand.")
        };
    }
    if copy.is_some_and(|copy| copy.by_hand) {
        let text = match sound {
            SoundMatch::Matched(found) => {
                format!("Set by hand. Sound matches at {}.", offset_text(found))
            }
            _ => "Set by hand, so matching leaves it alone.".to_owned(),
        };
        return SoundLine {
            button: Some(SoundButton::Automatic),
            ..say(&text)
        };
    }
    if let Some(problem) = deaf {
        return say(match problem {
            SoundProblem::Passthrough => {
                "Unavailable during audio passthrough. Turn it off in Settings, \
                 or set the offset by hand."
            }
            SoundProblem::Unsupported => "Unavailable for this audio. Set the offset by hand.",
        });
    }
    match sound {
        SoundMatch::Matched(found) => say(&format!(
            "Matched at {}. Still checking as you watch.",
            offset_text(found)
        )),
        SoundMatch::Likely(found) if copy.is_some_and(|copy| copy.runs_at(found)) => say(&format!(
            "Using {} for now. Still making sure.",
            offset_text(found)
        )),
        SoundMatch::Likely(found) => SoundLine {
            button: Some(SoundButton::UseNow),
            ..say(&format!(
                "Probably {}. Checking it isn't only the opening theme.",
                offset_text(found)
            ))
        },
        SoundMatch::Checking(found) => say(&format!(
            "Checking again. Staying at {} for now.",
            offset_text(found)
        )),
        SoundMatch::NoMatch => {
            say("No clear match yet. Still listening; you can set the offset by hand.")
        }
        _ => say("Listening. This takes a minute or two of steady playback."),
    }
}

/// A host's line under "Share sound matching".
/// Why friends with another copy can't be matched by this player's sound, while one wants it.
fn host_sound_text(view: &PartyView, deaf: Option<SoundProblem>) -> Option<&'static str> {
    match deaf {
        Some(SoundProblem::Passthrough) if view.wants_sound => Some(
            "Friends with another copy can't be matched by sound during audio passthrough. \
             Turn it off in Settings.",
        ),
        Some(SoundProblem::Unsupported) if view.wants_sound => {
            Some("Friends with another copy can't be matched by this audio's sound.")
        }
        _ => None,
    }
}

/// The page's row of buttons.
fn actions() -> Div {
    div()
        .px(INSET)
        .pt(space::XS)
        .pb(space::XS)
        .flex()
        .flex_wrap()
        .gap(space::SM)
}

/// The line under the title: what the connection is doing, or how many are watching.
fn status_line(view: &PartyView) -> String {
    match view.link {
        Link::Starting if view.is_host() => "Starting the party…".into(),
        Link::Starting | Link::Connecting => "Connecting to the host…".into(),
        Link::Knocking => "Waiting for the host to let you in…".into(),
        Link::Ended(EndReason::Reconnecting) => "Reconnecting…".into(),
        Link::Ended(_) => "Party ended".into(),
        Link::Live if view.roster.is_empty() => "Connecting…".into(),
        Link::Live => {
            let count = view
                .roster
                .iter()
                .filter(|row| row.member.state == MemberState::Playing)
                .count();
            if view.roster.len() == 1 && is_me(view, &view.roster[0]) {
                "Just you so far".to_owned()
            } else if count == 0
                && view
                    .roster
                    .iter()
                    .any(|row| row.member.state == MemberState::Paused)
            {
                "Paused".to_owned()
            } else if count == 0 {
                "Waiting".to_owned()
            } else {
                format!("{count} watching")
            }
        }
    }
}

/// Who the party is paused for, by the name the roster gives them. A paused party that
/// someone else is still opening the film for waits on them too, as after Play for everyone.
fn waiting_text(view: &PartyView, paused: bool) -> Option<String> {
    if view.ended().is_some() {
        return None;
    }
    let name = |row: &RosterRow| row.member.name.clone();
    let names: Vec<String> = match view.gate? {
        Gate::Waiting(id) => vec![
            (view.roster.iter())
                .find(|row| row.member.member_id == id)
                .map_or("someone".to_owned(), name),
        ],
        Gate::Ready if paused => (view.roster.iter())
            .filter(|row| !is_me(view, row))
            .filter(|row| {
                matches!(
                    row.member.state,
                    MemberState::Loading | MemberState::Buffering
                )
            })
            .map(name)
            .collect(),
        _ => return None,
    };
    match names.as_slice() {
        [] => None,
        [one] if view.waits_for_slow.is_some() => {
            Some(format!("Waiting for {one}, whose source is too slow"))
        }
        [one] => Some(format!("Waiting for {one}")),
        [one, two] => Some(format!("Waiting for {one} and {two}")),
        many => Some(format!("Waiting for {} people", many.len())),
    }
}

/// Host: each friend offered the shared video, and whether they may stream it.
fn streams(view: &PartyView) -> impl Iterator<Item = (u32, &str, bool)> {
    let rows = view.roster.iter().take(MAX_MEMBERS);
    rows.filter_map(|row| {
        let allowed = row.stream?.allowed;
        Some((row.member.member_id, row.member.name.as_str(), allowed))
    })
}

fn is_me(view: &PartyView, row: &RosterRow) -> bool {
    if view.is_host() {
        row.member.is_host
    } else {
        view.me == Some(row.member.member_id)
    }
}

fn notice_text(notice: &Notice) -> String {
    let by = &notice.by;
    let at = notice.at.map(format_time);
    match (notice.kind, at) {
        (NoticeKind::Paused, Some(at)) => format!("{by} paused at {at}"),
        (NoticeKind::Paused, None) => format!("{by} paused"),
        (NoticeKind::Played, _) => format!("{by} pressed play"),
        (NoticeKind::Seeked, Some(at)) => format!("{by} jumped to {at}"),
        (NoticeKind::Seeked, None) => format!("{by} jumped"),
        (NoticeKind::Joined, _) => format!("{by} joined"),
        (NoticeKind::Left, _) => format!("{by} left"),
        (NoticeKind::WaitingFor, _) => format!("Waiting for {by}"),
        (NoticeKind::DifferentRelease, _) => format!("{by} is on a different release"),
        (NoticeKind::DifferentLength, _) => format!("{by}'s copy is a different length"),
        (NoticeKind::Denied, _) => "Only the host can play, pause or seek".into(),
    }
}

/// A preview guest's copy: the fixture film against a host on a theatrical cut of its own, set
/// 1.3 s apart. While choosing there is no copy yet.
pub(super) fn preview_copy(party: &mut Party, selection: &PlaybackSelection, choosing: bool) {
    let media = PartyMedia {
        film_id: selection.film.id.clone(),
        kind: selection.film.kind,
        video_id: selection.video_id.clone(),
        title: selection.film.name.clone(),
        release: crate::fixtures::party_release(!choosing),
        shared: None,
    };
    let mine = crate::party::copies::describe(&selection.groups, selection.source);
    party.preview_copy(
        media,
        mine.filter(|_| !choosing),
        TimelineOffset::from_millis(1_300),
    );
}

/// Puts matching by sound in the state `--party-sound` names.
pub(super) fn preview_sound(view: &mut PartyView, kind: &str) {
    if matches!(view.role, Role::Host { .. }) {
        view.wants_sound = kind != "unshared";
    } else {
        let found = TimelineOffset::from_millis(1_300);
        view.sound = match kind {
            "matched" | "by-hand" => SoundMatch::Matched(found),
            "likely" => SoundMatch::Likely(TimelineOffset::from_millis(2_100)),
            "checking" => SoundMatch::Checking(found),
            "no-match" => SoundMatch::NoMatch,
            "cut" => SoundMatch::DifferentCut,
            _ => SoundMatch::Listening,
        };
    }
}

/// A made-up party for `--party-preview` captures: four people, one buffering and one on
/// another release.
pub(super) fn preview(kind: &str) -> PartyView {
    use crate::party::{InviteLink, NoticeEntry};
    use panorama_core::party::MemberView;
    let person = |member_id, name: &str, state, release_matched, is_host, path| RosterRow {
        member: MemberView {
            aside: None,
            member_id,
            name: name.into(),
            state,
            late: false,
            release_matched,
            is_host,
            problem: None,
        },
        path,
        stream: None,
    };
    let host = matches!(kind, "host" | "host-details" | "sharing");
    let mut view = crate::party::worst_case(PartyView {
        role: if host {
            Role::Host {
                invite: Some(InviteLink::preview()),
                settings: HostSettings::default(),
            }
        } else {
            Role::Member
        },
        link: match kind {
            "ended" => Link::Ended(EndReason::Bye(ByeReason::HostLeft)),
            "reconnecting" => Link::Ended(EndReason::Reconnecting),
            _ => Link::Live,
        },
        roster: vec![
            person(
                0,
                "Billy",
                MemberState::Playing,
                true,
                true,
                Some(PathKind::Direct),
            ),
            person(
                1,
                "Alex",
                MemberState::Playing,
                true,
                false,
                Some(PathKind::Direct),
            ),
            person(
                2,
                "Sam",
                MemberState::Buffering,
                true,
                false,
                Some(PathKind::Relayed),
            ),
            person(
                3,
                "Rina",
                MemberState::Away,
                false,
                false,
                Some(PathKind::Direct),
            ),
        ],
        anyone_controls: false,
        notices: vec![NoticeEntry {
            notice: Notice {
                kind: NoticeKind::Paused,
                by: "Alex".into(),
                at: Some(724.0),
            },
            at: Instant::now(),
        }],
        sync: PartySync::default(),
        me: Some(if host { 0 } else { 1 }),
        gate: (host || kind == "member").then_some(Gate::Waiting(2)),
        different_length: kind == "member",
        sound: SoundMatch::default(),
        sound_epoch: 0,
        wants_sound: false,
        resumes: false,
        can_play_on: host,
        relayed: Vec::new(),
        waits_for_slow: None,
        behind: false,
        no_wait: false,
        code: None,
        knocks: Vec::new(),
    });
    if kind == "sharing" {
        crate::party::share::preview_viewers(&mut view);
    }
    crate::party::preview_door(&mut view);
    view
}

/// What the people of a hosted [`preview`] measured.
pub(super) fn preview_health(view: &PartyView) -> PartyHealth {
    if !view.is_host() {
        return PartyHealth::default();
    }
    let healths = [
        SourceHealth::new(Some(212.0), None, Some(15.2), None),
        SourceHealth::new(Some(48.0), Some(42.0), Some(15.2), None),
        SourceHealth::new(
            Some(0.0),
            Some(3.1),
            Some(15.2),
            Some(SourceTrouble::Limited),
        ),
    ];
    let at = Instant::now();
    let ids = view.roster.iter().map(|row| row.member.member_id);
    let heard = ids.zip(healths.map(|health| HeardHealth { health, at }));
    PartyHealth(heard.collect())
}

/// Everything a guest can reach below the people.
const GUEST_CONTROLS: [usize; OFFSET_STEPS.len() + 6] = [
    slot::PARTY_OFFSET,
    slot::PARTY_OFFSET + 1,
    slot::PARTY_OFFSET + 2,
    slot::PARTY_OFFSET + 3,
    slot::PARTY_OFFSET + 4,
    slot::PARTY_SOUND,
    slot::PARTY_SOUND_AGAIN,
    slot::PARTY_FOLLOW_SUBTITLES,
    slot::PARTY_FOLLOW_AUDIO,
    slot::PARTY_NO_WAIT,
    slot::PARTY_PASS_ON,
];

/// The row below the people that holds a guest's control. With the host's own file, `shared`,
/// the offset's heading, its steps and the sound switch are not there.
fn guest_row(slot: usize, shared: bool) -> Option<usize> {
    let row: usize = match slot {
        slot::PARTY_SOUND | slot::PARTY_SOUND_AGAIN => 2,
        slot::PARTY_FOLLOW_SUBTITLES => 4,
        slot::PARTY_FOLLOW_AUDIO => 5,
        slot::PARTY_NO_WAIT => 8,
        slot::PARTY_PASS_ON => 11,
        _ => 1,
    };
    row.checked_sub(if shared { 3 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hosts_own_file_leaves_no_gap_where_the_offset_was() {
        let rows = |shared| GUEST_CONTROLS.map(|slot| guest_row(slot, shared));
        assert_eq!(
            rows(false).map(Option::unwrap),
            [1, 1, 1, 1, 1, 2, 2, 4, 5, 8, 11]
        );
        let shared = rows(true);
        assert_eq!(shared[..7], [None; 7]);
        // A heading, two switches and a line; a heading, a switch and a line; a heading.
        assert_eq!(shared[7..], [Some(1), Some(2), Some(5), Some(8)]);
    }

    fn notice(kind: NoticeKind, at: Option<f64>) -> Notice {
        Notice {
            kind,
            by: "Sam".into(),
            at,
        }
    }

    #[test]
    fn roster_summary_only_counts_people_actually_playing() {
        let mut view = preview("host");
        view.roster.truncate(4);
        for (row, state) in view.roster.iter_mut().zip([
            MemberState::Playing,
            MemberState::Playing,
            MemberState::Buffering,
            MemberState::Away,
        ]) {
            row.member.state = state;
        }
        assert_eq!(status_line(&view), "2 watching");
        for row in &mut view.roster {
            row.member.state = MemberState::Paused;
        }
        assert_eq!(status_line(&view), "Paused");
    }

    #[test]
    fn an_offset_reads_as_signed_seconds() {
        let text = |millis| offset_text(TimelineOffset::from_millis(millis));
        assert_eq!(text(1_300), "+1.3 s");
        assert_eq!(text(-400), "\u{2212}0.4 s");
        assert_eq!(text(0), "0.0 s");
    }

    #[test]
    fn the_sound_line_says_who_set_the_offset_and_offers_the_way_back() {
        let at = TimelineOffset::from_millis;
        let found = SoundMatch::Matched(at(1_300));
        let media = PartyMedia {
            film_id: "tt1".into(),
            kind: panorama_core::addons::Kind::Movie,
            video_id: "tt1".into(),
            title: "Film".into(),
            release: crate::fixtures::party_release(true),
            shared: None,
        };
        let mine = (&media.release).into();
        let mut copy = GuestCopy::new(media, mine);
        let mut line = |sound, deaf, by_hand| {
            copy.by_hand = by_hand;
            let line = sound_line(true, sound, deaf, Some(&copy));
            (line.text.to_string(), line.warns, line.button)
        };
        let (text, warns, again) = line(found, None, false);
        assert!(text.starts_with("Matched at +1.3 s.") && !warns && again.is_none());
        let (text, _, again) = line(SoundMatch::Likely(at(1_300)), None, false);
        assert!(text.starts_with("Probably +1.3 s."));
        assert_eq!(again, Some(SoundButton::UseNow));
        let (text, _, again) = line(SoundMatch::Likely(at(0)), None, false);
        assert!(text.starts_with("Using 0.0 s") && again.is_none(), "{text}");
        let (text, warns, again) = line(found, None, true);
        assert!(text.starts_with("Set by hand.") && !warns);
        assert_eq!(again, Some(SoundButton::Automatic));
        let (_, warns, again) = line(SoundMatch::DifferentCut, None, true);
        assert!(warns);
        assert_eq!(again, Some(SoundButton::CheckAgain));
        let deaf = Some(SoundProblem::Passthrough);
        assert!(
            line(SoundMatch::Listening, deaf, false)
                .0
                .contains("passthrough")
        );
        // Off, it only says what turning it on would do.
        let off = sound_line(false, SoundMatch::DifferentCut, deaf, None);
        assert!(off.text.contains("stays on this computer") && !off.warns);
    }

    #[test]
    fn notices_read_as_sentences() {
        assert_eq!(
            notice_text(&notice(NoticeKind::Paused, Some(724.0))),
            "Sam paused at 12:04"
        );
        assert_eq!(
            notice_text(&notice(NoticeKind::Seeked, Some(2470.0))),
            "Sam jumped to 41:10"
        );
        assert_eq!(
            notice_text(&notice(NoticeKind::WaitingFor, None)),
            "Waiting for Sam"
        );
    }

    #[test]
    fn waiting_pill_names_the_member_the_party_waits_for() {
        let mut view = preview("member");
        view.gate = Some(Gate::Waiting(2));
        assert_eq!(
            waiting_text(&view, false).as_deref(),
            Some("Waiting for Sam")
        );
        view.gate = Some(Gate::Waiting(9));
        assert_eq!(
            waiting_text(&view, false).as_deref(),
            Some("Waiting for someone")
        );
        view.gate = Some(Gate::Ready);
        assert_eq!(waiting_text(&view, false), None);
        view.gate = None;
        assert_eq!(waiting_text(&view, true), None);
        let mut ended = preview("ended");
        ended.gate = Some(Gate::Waiting(2));
        assert_eq!(waiting_text(&ended, false), None);
    }

    #[test]
    fn a_held_start_names_who_is_still_opening_the_film() {
        let mut view = preview("host");
        view.gate = Some(Gate::Ready);
        assert_eq!(
            waiting_text(&view, true).as_deref(),
            Some("Waiting for Sam")
        );
        view.roster[3].member.state = MemberState::Loading;
        assert_eq!(
            waiting_text(&view, true).as_deref(),
            Some("Waiting for Sam and Rina")
        );
        view.roster[1].member.state = MemberState::Loading;
        assert_eq!(
            waiting_text(&view, true).as_deref(),
            Some("Waiting for 3 people")
        );
        view.roster[0].member.state = MemberState::Loading;
        assert_eq!(
            waiting_text(&view, true).as_deref(),
            Some("Waiting for 3 people")
        );
        assert_eq!(waiting_text(&view, false), None);
    }
}
