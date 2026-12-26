//! The sidebar's way into a watch party: a field for the room code or invite link the host sent.
use crate::theme::space;
use crate::{
    a11y::Spoken,
    app::AppShell,
    assets::Weighted,
    button::Button,
    home_layout::ViewSettings,
    party_lobby::{NextControl, PreviousControl},
    sidebar::{SIDEBAR_WIDTH, join_bounds},
    theme::{Typography, motion::*},
    transition::Tween,
    ui,
};
use gpui::{
    Context, Div, Entity, FocusHandle, Focusable, FontWeight, MouseDownEvent, ScrollEvent,
    Stateful, Subscription, Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use panorama_core::party::{
    code::RoomCode,
    transport::{InviteError, parse_invite},
};
use std::time::Instant;

const WIDTH: f32 = 320.0;

/// Why a pasted link did not join.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Problem {
    Empty,
    NotInvite,
    Broken,
}

impl Problem {
    pub fn of(invite: &str, error: InviteError) -> Self {
        if invite.trim().is_empty() {
            Self::Empty
        } else if matches!(error, InviteError::Scheme) {
            Self::NotInvite
        } else {
            Self::Broken
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::Empty => "Type the room code or paste the invite link first.",
            Self::NotInvite => "That isn't a room code or a Panorama invite link.",
            Self::Broken => "That invite link is incomplete. Ask the host to copy it again.",
        }
    }
}

/// Whether copied text is worth filling the field with. A bare eight-letter word could be
/// anything, so a code counts only with its hyphen or as a link.
fn looks_like_invite(text: &str) -> bool {
    parse_invite(text).is_ok() || (text.contains(['-', '/']) && RoomCode::from_link(text).is_some())
}

/// The Join watch party popover beside the sidebar.
pub struct JoinParty {
    pub open: bool,
    presence: Tween,
    input: Option<Entity<InputState>>,
    problem: Option<Problem>,
    submit: FocusHandle,
    _events: Option<Subscription>,
}

impl JoinParty {
    pub fn new(cx: &mut Context<AppShell>) -> Self {
        Self {
            open: false,
            presence: Tween::fixed(0.0),
            input: None,
            problem: None,
            submit: cx.focus_handle(),
            _events: None,
        }
    }

    fn set_open(&mut self, open: bool) {
        self.open = open;
        self.problem = None;
        self.presence.retarget(
            if open { 1.0 } else { 0.0 },
            if open { MENU_ENTER } else { MENU_EXIT },
            Some(if open { EASE_MENU } else { EASE_IN }),
            Instant::now(),
        );
    }

    /// Wheel, scroll and resize dismiss without an exit transition.
    pub fn dismiss(&mut self) {
        self.open = false;
        self.presence = Tween::fixed(0.0);
    }

    pub fn holds_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.open
            && (self.submit.is_focused(window)
                || (self.input.as_ref())
                    .is_some_and(|input| input.focus_handle(cx).is_focused(window)))
    }

    pub fn moving(&self, reduced: bool) -> bool {
        self.presence.moving(Instant::now(), reduced)
    }

    pub fn visible(&self, reduced: bool) -> bool {
        self.open || self.moving(reduced)
    }
}

impl AppShell {
    /// Opens the field, filled in when the clipboard already holds an invite link or a room
    /// code, or closes it.
    pub(crate) fn toggle_join(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.join.open {
            self.close_join(window, cx);
            return;
        }
        self.menu.set_open(false);
        self.join.set_open(true);
        let input = match &self.join.input {
            Some(input) => input.clone(),
            None => {
                let input = cx
                    .new(|cx| InputState::new(window, cx).placeholder("Room code or invite link"));
                self.join._events = Some(cx.subscribe_in(
                    &input,
                    window,
                    |shell, _, event, window, cx| match event {
                        InputEvent::PressEnter { .. } => shell.submit_join(window, cx),
                        InputEvent::Change if shell.join.problem.is_some() => {
                            shell.join.problem = None;
                            cx.notify();
                        }
                        _ => {}
                    },
                ));
                self.join.input = Some(input.clone());
                input
            }
        };
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .filter(|text| looks_like_invite(text))
            .unwrap_or_default();
        input.update(cx, |input, cx| input.set_value(copied.trim(), window, cx));
        input.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    pub(crate) fn close_join(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.join.set_open(false);
        self.sidebar.join.focus(window, cx);
        cx.notify();
    }

    /// Between the field and Join, the popover's two stops.
    fn cycle_join(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.join.input {
            Some(input) if self.join.submit.is_focused(window) => {
                input.focus_handle(cx).focus(window, cx)
            }
            _ => self.join.submit.focus(window, cx),
        }
        cx.notify();
    }

    fn submit_join(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(invite) = self
            .join
            .input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
        else {
            return;
        };
        if let Err(error) = self.join_party_from_invite(&invite, None, window, cx) {
            self.join.problem = Some(Problem::of(&invite, error));
            if let Some(input) = &self.join.input {
                input.focus_handle(cx).focus(window, cx);
            }
        }
        cx.notify();
    }

    /// While open, a full-window transparent layer under the popover: a press or wheel outside
    /// it closes it without reaching the page.
    pub(crate) fn join_catcher(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("join-party-catcher")
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down(cx.listener(|shell, _: &MouseDownEvent, _, cx| {
                shell.keyboard_navigation = false;
                shell.join.set_open(false);
                cx.notify();
            }))
            .on_scroll(cx.listener(|shell, _: &ScrollEvent, _, cx| {
                shell.join.dismiss();
                cx.notify();
            }))
    }

    pub(crate) fn join_popover(
        &self,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = view.theme;
        let viewport = window.viewport_size();
        let anchor = join_bounds(viewport);
        let progress = self.join.presence.value(Instant::now(), view.reduced);
        let rise = if view.reduced {
            0.0
        } else {
            6.0 * (1.0 - progress)
        };
        let shadow = crate::theme::elevation::menu_shadow(theme);
        let title = "Join a watch party";
        let detail = "Type the room code, or paste the invite link the host sent you.";
        let has_sidebar = self.history.current().has_sidebar();
        let popover = div()
            .id("join-party")
            .role(gpui::Role::Dialog)
            .aria_label(title)
            // Tab stays in the popover for as long as it covers the page.
            .key_context("PanoramaLobby")
            .on_action(
                cx.listener(|shell, _: &NextControl, window, cx| shell.cycle_join(window, cx)),
            )
            .on_action(
                cx.listener(|shell, _: &PreviousControl, window, cx| shell.cycle_join(window, cx)),
            )
            .absolute()
            .when(has_sidebar, |popover| {
                popover
                    .left(px(SIDEBAR_WIDTH + 8.0))
                    .bottom(viewport.height - anchor.bottom() - px(rise))
            })
            .when(!has_sidebar, |popover| {
                popover
                    .right(px(24.0))
                    .top(px(crate::titlebar::SAFE_TOP + 58.0 + rise))
            })
            .w(px(WIDTH))
            .p(space::LG)
            .flex()
            .flex_col()
            .bg(theme.surface)
            .text_color(theme.ink)
            .opacity(progress)
            .occlude()
            .shadow(shadow)
            .child(
                div()
                    .id("join-party-title")
                    .titled(title, 1)
                    .label()
                    .weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .child(
                div()
                    .id("join-party-detail")
                    .spoken(detail)
                    .mt(space::XS)
                    .caption()
                    .text_color(theme.ink_muted)
                    .child(detail),
            );
        let Some(input) = self.join.input.clone() else {
            return popover;
        };
        let focused = input.focus_handle(cx).is_focused(window);
        popover
            .child(
                ui::field::frame(focused, self.join.problem.is_some())
                    .mt(space::LG)
                    .child(ui::field::input(
                        Input::new(&input).aria_label("Room code or invite link"),
                    )),
            )
            .when_some(self.join.problem, |popover, problem| {
                popover.child(ui::field::error("join-party-problem", problem.text()))
            })
            .child(
                div().mt(space::LG).flex().justify_end().child(
                    Button::primary("join-party-submit", "Join")
                        .aria_label("Join watch party")
                        .compact()
                        .focus(&self.join.submit, view.keyboard)
                        .tab_stop(self.join.open)
                        .on_click(
                            cx.listener(|shell, _, window, cx| shell.submit_join(window, cx)),
                        ),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rejected_link_says_what_to_paste_instead() {
        assert_eq!(Problem::of("  ", InviteError::Scheme), Problem::Empty);
        assert_eq!(
            Problem::of("https://example.com", InviteError::Scheme),
            Problem::NotInvite
        );
        assert_eq!(
            Problem::of("panorama://party/abc", InviteError::Shape),
            Problem::Broken
        );
    }

    #[test]
    fn only_clear_codes_fill_the_field_from_the_clipboard() {
        assert!(looks_like_invite("K7MP-4XQR"));
        assert!(looks_like_invite("https://panorama.pbilly.dev/K7MP4XQR"));
        assert!(looks_like_invite(crate::party::handoff::SAMPLE_INVITE));
        assert!(!looks_like_invite("PASSWORD"));
        assert!(!looks_like_invite("some notes"));
    }
}
