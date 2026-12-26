use crate::theme::space;
use crate::{
    a11y::Spoken,
    app::AppShell,
    app_state::Account,
    party_lobby::{NextControl, PreviousControl},
    sidebar::SIDEBAR_WIDTH,
    theme::{Typography, focus_ring, motion::*},
    transition::Tween,
};
use gpui::{
    Bounds, Context, Div, FocusHandle, MouseDownEvent, Pixels, ScrollEvent, Stateful, Window, div,
    prelude::*, px,
};
use std::time::Instant;

const WIDTH: f32 = 224.0;

/// One row of the account popup.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuEntry {
    /// Ends the session.
    LogOut,
    /// Opens the sign-in dialog.
    LogIn,
}

impl MenuEntry {
    /// Visible and accessible label.
    pub fn label(self) -> &'static str {
        match self {
            Self::LogOut => "Sign out",
            Self::LogIn => "Sign in",
        }
    }
}

/// The popup's one row. The sidebar has its own items for Addons, the watch party and a new
/// version, so the account popup holds the session alone.
pub fn entry(signed_in: bool) -> MenuEntry {
    if signed_in {
        MenuEntry::LogOut
    } else {
        MenuEntry::LogIn
    }
}

/// Retained account-popup presence and keyboard focus.
pub struct AccountMenu {
    /// Whether the popup accepts interaction.
    pub open: bool,
    presence: Tween,
    focus: FocusHandle,
}
impl AccountMenu {
    /// Allocate a focus target for each possible row.
    pub fn new(cx: &mut Context<AppShell>) -> Self {
        Self {
            open: false,
            presence: Tween::fixed(0.0),
            focus: cx.focus_handle().tab_stop(false),
        }
    }
    /// Open, or close when already open.
    pub fn toggle(&mut self) {
        self.set_open(!self.open);
    }
    /// Reverse popup presence from its current pose.
    pub fn set_open(&mut self, open: bool) {
        self.open = open;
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
    /// Whether presence needs more frames.
    pub fn moving(&self, reduced: bool) -> bool {
        self.presence.moving(Instant::now(), reduced)
    }
    /// Whether the popup remains painted for its exit.
    pub fn visible(&self, reduced: bool) -> bool {
        self.open || self.moving(reduced)
    }
    pub fn holds_focus(&self, window: &Window) -> bool {
        self.open && self.focus.is_focused(window)
    }
    pub fn focus_first(&self, window: &mut Window, cx: &mut Context<AppShell>) {
        self.focus.focus(window, cx);
    }
    /// While open, a full-window transparent layer under the popup: any press or wheel outside
    /// the popup lands here and closes it without reaching the page.
    pub fn catcher(&self, cx: &mut Context<AppShell>) -> Stateful<Div> {
        div()
            .id("account-menu-catcher")
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down(cx.listener(|shell, _: &MouseDownEvent, _, cx| {
                shell.keyboard_navigation = false;
                shell.menu.set_open(false);
                cx.notify();
            }))
            .on_scroll(cx.listener(|shell, _: &ScrollEvent, _, cx| {
                shell.menu.dismiss();
                cx.notify();
            }))
    }
    pub fn render(
        &self,
        view: crate::home_layout::ViewSettings,
        account: &Account,
        anchor: Bounds<Pixels>,
        window: &Window,
        cx: &mut Context<AppShell>,
    ) -> Stateful<Div> {
        let theme = view.theme;
        let reduced = view.reduced;
        let viewport = window.viewport_size();
        let progress = self.presence.value(Instant::now(), reduced);
        let rise = if reduced { 0.0 } else { 6.0 * (1.0 - progress) };
        let email = match account {
            Account::SignedIn(email) => Some(email.clone()),
            _ => None,
        };
        let entry = entry(matches!(account, Account::SignedIn(_)));
        let label = entry.label();
        crate::ui::menu::panel()
            .id("account-menu")
            .role(gpui::Role::Menu)
            .aria_label("Account")
            // Tab closes a menu, back on the button that opened it.
            .key_context("PanoramaLobby")
            .on_action(
                cx.listener(|shell, _: &NextControl, window, cx| shell.close_menu(window, cx)),
            )
            .on_action(
                cx.listener(|shell, _: &PreviousControl, window, cx| shell.close_menu(window, cx)),
            )
            .absolute()
            .left(px(SIDEBAR_WIDTH + 8.0))
            .bottom(viewport.height - anchor.bottom() - px(rise))
            .w(px(WIDTH))
            .opacity(progress)
            .when_some(email, |menu, email| {
                menu.child(
                    div()
                        .id("account-email")
                        .spoken(format!("Signed in as {email}"))
                        .px(space::MD)
                        .pt(space::SM)
                        .pb(space::MD)
                        .mb(space::XS)
                        .border_b_1()
                        .border_color(theme.rule)
                        .child(
                            div()
                                .caption()
                                .text_color(theme.ink_muted)
                                .child("Signed in as"),
                        )
                        .child(div().label().truncate().child(email)),
                )
            })
            .child(focus_ring(
                crate::ui::menu::item(
                    div().id(("account-entry", entry as usize)).w_full(),
                    label,
                    false,
                    false,
                )
                .role(gpui::Role::MenuItem)
                .aria_label(label)
                .on_click(cx.listener(move |shell, _, window, cx| {
                    shell.menu.set_open(false);
                    match entry {
                        MenuEntry::LogOut => {
                            shell.state.update(cx, |state, cx| state.sign_out(cx));
                            shell.sidebar.account.focus(window, cx);
                        }
                        MenuEntry::LogIn => shell.open_login(window, cx),
                    }
                    cx.notify();
                })),
                &self.focus,
                theme,
                self.open,
                view.keyboard,
                0.0,
                window,
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_account_popup_holds_the_session() {
        assert_eq!(entry(false), MenuEntry::LogIn);
        assert_eq!(entry(true), MenuEntry::LogOut);
    }
}
