//! The watch party in the player: its panel page, and a toast for what others do.
use super::{
    Player,
    panel_widgets::{detail, group, slot},
    time::format_time,
};
use crate::{
    button::{Button, Icon},
    party::{EndReason, Link, PartySync, PartyView, Role, RosterRow},
    theme::{Theme, Typography},
};
use gpui::{AnyElement, ClipboardItem, Div, SharedString, Window, div, prelude::*, px};
use panorama_core::party::{
    ByeReason, Gate, HostSettings, MemberState, Notice, NoticeKind, transport::PathKind,
};
use std::time::{Duration, Instant};

/// The party page's scroll handle, after the Subtitles tab page.
const PARTY_SCROLL: usize = 5;
const TOAST_FOR: Duration = Duration::from_secs(3);
const TOAST_FADE: Duration = Duration::from_millis(200);
const TOAST_QUEUE: usize = 3;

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
    ended: bool,
    /// The link to the host dropped and is being retried: a banner stays up until it is back.
    reconnecting: bool,
    toast: Option<(SharedString, Instant)>,
    /// What happened while a toast was up, so none goes unread.
    queued: std::collections::VecDeque<SharedString>,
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
                toast = Some(notice_text(&entry.notice));
            }
        }
        self.party_ui.primed = true;
        if self.party_ui.copy_pending
            && let Role::Host {
                invite: Some(link), ..
            } = &view.role
        {
            let link = link.as_str().to_owned();
            self.party_ui.copy_pending = false;
            if self.args.party_preview.is_none() {
                cx.write_to_clipboard(ClipboardItem::new_string(link));
            }
            toast = Some("Invite link copied. Send it to your friends.".into());
        }
        if self
            .party_ui
            .switches
            .is_some_and(|seen| party.switches > seen)
        {
            let host = view
                .roster
                .iter()
                .find(|row| row.member.is_host)
                .map_or("The host", |row| row.member.name.as_str());
            toast = Some(format!("{host} switched the source"));
        }
        self.party_ui.switches = Some(party.switches);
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
                toast = Some(crate::party::ended_text(reason, view.is_host()).into());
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
                        .px(px(16.0))
                        .py(px(9.0))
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
                    .px(px(16.0))
                    .py(px(9.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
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
            .pb(px(10.0));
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
                    .pt(px(16.0)),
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
            let status = div()
                .px(px(20.0))
                .pt(px(16.0))
                .pb(px(8.0))
                .flex()
                .items_start()
                .gap(px(8.0))
                .label()
                .text_color(theme.ink)
                .when(reconnecting, |status| {
                    status.child(div().pt(px(3.0)).child(crate::party::person::spinner(
                        0,
                        theme,
                        self.reduced,
                    )))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(crate::party::ended_text(reason, host)),
                );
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
        if let Role::Host { invite, .. } = &view.role {
            row = row.child(
                self.party_button(
                    Button::glass(
                        "party-copy",
                        if invite.is_some() {
                            "Copy invite link"
                        } else {
                            "Getting invite link…"
                        },
                    )
                    .leading(Icon::Copy)
                    .disabled(invite.is_none()),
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
            .gap(px(12.))
            .px(px(20.))
            .pt(px(if compact { 8. } else { 14. }))
            .pb(px(6.))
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
                    .text_size(px(13.))
                    .text_color(theme.ink.opacity(0.88))
                    .child(summary),
            );
        let people = body.pb_0().children(view.roster.iter().map(|person| {
            div().flex_none().px(px(20.)).child(
                crate::party::person::row(person, &view, true, theme, self.reduced)
                    .when(compact, |row| row.min_h(px(37.)).py(px(2.))),
            )
        }));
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
        let section =
            |title| group(title, theme).when(compact, |g| g.mt(px(3.)).pt(px(10.)).pb(px(2.)));
        let mut body = div().flex_none().pb(px(8.));
        if let Role::Host { settings, .. } = &view.role {
            let settings = *settings;
            body = body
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
                ));
        } else {
            let sync = view.sync;
            body = body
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
                ));
        }
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .child(header)
            .child(people)
            .child(body)
            .child(
                row.flex_none()
                    .border_t_1()
                    .border_color(theme.ink.opacity(0.13))
                    .py(px(if compact { 8. } else { 12. }))
                    .when(host, |b| b.justify_between())
                    .when(!host, |b| b.justify_end()),
            )
            .into_any_element()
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

    fn copy_invite(&mut self, cx: &mut gpui::Context<Self>) {
        let link = self
            .state
            .read(cx)
            .party
            .as_ref()
            .and_then(|party| match &party.view.role {
                Role::Host {
                    invite: Some(link), ..
                } => Some(link.as_str().to_owned()),
                _ => None,
            });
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

/// The page's row of buttons.
fn actions() -> Div {
    div()
        .px(px(20.0))
        .pt(px(4.0))
        .pb(px(4.0))
        .flex()
        .flex_wrap()
        .gap(px(8.0))
}

/// The line under the title: what the connection is doing, or how many are watching.
fn status_line(view: &PartyView) -> String {
    match view.link {
        Link::Starting if view.is_host() => "Starting the party…".into(),
        Link::Starting | Link::Connecting => "Connecting to the host…".into(),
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
        [one] => Some(format!("Waiting for {one}")),
        [one, two] => Some(format!("Waiting for {one} and {two}")),
        many => Some(format!("Waiting for {} people", many.len())),
    }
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

/// A made-up party for `--party-preview` captures: four people, one buffering and one on
/// another release.
pub(super) fn preview(kind: &str) -> PartyView {
    use crate::party::{InviteLink, NoticeEntry};
    use panorama_core::party::MemberView;
    let person = |member_id, name: &str, state, release_matched, is_host, path| RosterRow {
        member: MemberView {
            member_id,
            name: name.into(),
            state,
            late: false,
            release_matched,
            is_host,
            problem: None,
        },
        path,
    };
    let host = kind == "host";
    crate::party::worst_case(PartyView {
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
        gate: matches!(kind, "host" | "member").then_some(Gate::Waiting(2)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
