pub use crate::theme::SIDEBAR_WIDTH;
use crate::theme::space;
use crate::{
    app::AppShell,
    app_state::Account,
    assets::Weighted,
    home_layout::ViewSettings,
    router::Destination,
    theme::{focus_ring, typography::LABEL},
    titlebar::SAFE_TOP,
};
use gpui::{
    Bounds, Context, Div, FocusHandle, FontWeight, Pixels, Size, Stateful, Window, bounds, div,
    point, prelude::*, px, size, svg,
};

const ITEM: f32 = 48.0;
const GLYPH: f32 = 24.0;
const LOGO: f32 = 32.0;
const LOGO_TOP: f32 = SAFE_TOP + 14.0;
const LOGO_HEIGHT: f32 = LOGO * 197.0 / 366.0;
/// Vertical centre of the wordmark, so top-bar controls on routes can line up with it.
pub const LOGO_CENTER: f32 = LOGO_TOP + LOGO_HEIGHT * 0.5;

pub struct Sidebar {
    items: [FocusHandle; Destination::ALL.len()],
    pub(crate) join: FocusHandle,
    pub(crate) update: FocusHandle,
    pub(crate) account: FocusHandle,
}

/// The sidebar's watch party item, last in the list under the pages. It is always there, so
/// the list never shifts, and does what fits the moment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PartyEntry {
    /// Opens the field for a room code or invite link.
    Join,
    /// Joining plays the host's film, which needs an account: signing in comes first.
    SignIn,
    /// Already in a party: opens it, like the Watch party pill.
    Open,
}

impl PartyEntry {
    pub fn for_session(signed_in: bool, in_party: bool) -> Self {
        match (signed_in, in_party) {
            (_, true) => Self::Open,
            (true, false) => Self::Join,
            (false, false) => Self::SignIn,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Join | Self::SignIn => "Join watch party",
            Self::Open => "Watch party",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Join | Self::SignIn => "user-plus.svg",
            Self::Open => crate::button::Icon::Users.path(),
        }
    }
}

/// What the sidebar's bottom controls show: which popover is open, and whether a party is on.
#[derive(Clone, Copy, Debug, Default)]
pub struct SidebarStatus {
    pub account_menu: bool,
    pub join: bool,
    pub in_party: bool,
    /// A newer version is out.
    pub update: bool,
    /// Its dialog is open.
    pub update_open: bool,
    /// A stream addon's server didn't answer the last check.
    pub addon_trouble: bool,
}

impl Sidebar {
    pub fn new(cx: &mut Context<AppShell>) -> Self {
        Self {
            items: std::array::from_fn(|_| cx.focus_handle()),
            join: cx.focus_handle(),
            update: cx.focus_handle(),
            account: cx.focus_handle(),
        }
    }

    /// Focus the item for `active`, or the first item when no destination is current.
    pub fn focus(
        &self,
        active: Option<Destination>,
        window: &mut Window,
        cx: &mut Context<AppShell>,
    ) {
        let index = active
            .and_then(|active| Destination::ALL.iter().position(|d| *d == active))
            .unwrap_or(0);
        self.items[index].focus(window, cx);
    }

    /// No fill on any route; routes that draw media start their left scrim at x = 0.
    /// Logo at top = SAFE_TOP + 14; items centred; avatar at `avatar_bounds`.
    /// Current page: `on_selected_solid` glyph on a `selected_solid` circle. Others: `ink_muted`,
    /// with a glass circle on hover. A popup's trigger keeps the glass circle while it is open, so
    /// it never reads as the page you are on.
    pub fn render(
        &self,
        active: Option<Destination>,
        account: &Account,
        status: SidebarStatus,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<AppShell>,
    ) -> Stateful<Div> {
        let theme = view.theme;
        let party = self.party_item(
            PartyEntry::for_session(matches!(account, Account::SignedIn(_)), status.in_party),
            status.join,
            view,
            window,
            cx,
        );
        let update = status
            .update
            .then(|| self.update_item(status.update_open, view, window, cx));
        let trouble = |destination| status.addon_trouble && destination == Destination::Addons;
        let mut items = Destination::ALL
            .iter()
            .zip(&self.items)
            .map(|(&destination, focus)| {
                let current = active == Some(destination);
                div()
                    .relative()
                    .w(px(SIDEBAR_WIDTH))
                    .h(px(ITEM))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(focus_ring(
                        div()
                            .id(("sidebar-item", destination as usize))
                            .size(px(ITEM))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .role(gpui::Role::Link)
                            .aria_label(destination.label())
                            .when(trouble(destination), |item| {
                                item.aria_description("A streaming addon can't be reached")
                            })
                            .when(current, |item| {
                                item.bg(theme.selected_solid)
                                    .aria_description("Current page")
                            })
                            .when(destination == Destination::Search, |item| {
                                item.aria_keyshortcuts("/")
                            })
                            .when(!current, |item| item.hover(|style| style.bg(theme.glass)))
                            .on_click(cx.listener(move |shell, _, window, cx| {
                                shell.go(destination, window, cx)
                            }))
                            .relative()
                            .child(
                                svg()
                                    .path(destination.icon().path())
                                    .size(px(GLYPH))
                                    .text_color(if current {
                                        theme.on_selected_solid
                                    } else {
                                        theme.ink_muted
                                    }),
                            )
                            .when(trouble(destination), |item| {
                                item.child(
                                    div()
                                        .absolute()
                                        .top(px((ITEM - GLYPH) * 0.5 - 1.0))
                                        .right(px((ITEM - GLYPH) * 0.5 - 1.0))
                                        .size(px(7.0))
                                        .rounded_full()
                                        .bg(theme.danger),
                                )
                            }),
                        focus,
                        theme,
                        view.active,
                        view.keyboard,
                        ITEM * 0.5,
                        window,
                    ))
            })
            .map(IntoElement::into_any_element)
            .collect::<Vec<_>>();
        // Watch party sits above Settings, which stays last.
        items.insert(PARTY_SLOT, party.into_any_element());

        let avatar = avatar_bounds(window.viewport_size());
        let initial = match account {
            Account::SignedIn(email) => email.chars().next().map(|c| c.to_uppercase().to_string()),
            _ => None,
        };
        let diameter = f32::from(avatar.size.width);
        let menu_open = status.account_menu;
        div()
            .id("sidebar")
            .role(gpui::Role::Navigation)
            .aria_label("Panorama")
            .absolute()
            .top_0()
            .left_0()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .text_color(theme.ink)
            .child(
                svg()
                    .path("icon.svg")
                    .absolute()
                    .top(px(LOGO_TOP))
                    .left(px((SIDEBAR_WIDTH - LOGO) * 0.5))
                    .w(px(LOGO))
                    .h(px(LOGO_HEIGHT))
                    .text_color(theme.ink),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(ITEM_GAP))
                    .children(items),
            )
            .children(update)
            .child(focus_ring(
                div()
                    .id("sidebar-account")
                    .absolute()
                    .left(avatar.origin.x)
                    .top(avatar.origin.y)
                    .size(px(diameter))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .bg(if menu_open {
                        theme.glass_hover
                    } else {
                        theme.glass
                    })
                    .hover(|style| style.bg(theme.glass_hover))
                    .role(gpui::Role::Button)
                    .aria_label("Account menu")
                    .aria_expanded(menu_open)
                    .on_click(cx.listener(|shell, event: &gpui::ClickEvent, window, cx| {
                        shell.open_menu(event, window, cx)
                    }))
                    .map(|avatar| match initial {
                        Some(initial) => avatar
                            .child(LABEL.apply(div()).weight(FontWeight::MEDIUM).child(initial)),
                        None => avatar.child(
                            svg()
                                .path(crate::button::Icon::Person.path())
                                .size(px(20.0))
                                .text_color(theme.ink),
                        ),
                    }),
                &self.account,
                theme,
                view.active,
                view.keyboard,
                diameter * 0.5,
                window,
            ))
    }
}

impl Sidebar {
    /// A newer version, just above the avatar. It opens what changed, and installs nothing
    /// until Update is pressed there.
    fn update_item(
        &self,
        open: bool,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<AppShell>,
    ) -> Div {
        let theme = view.theme;
        let at = update_bounds(window.viewport_size());
        div()
            .absolute()
            .left(at.origin.x)
            .top(at.origin.y)
            .child(focus_ring(
                div()
                    .id("sidebar-update")
                    .relative()
                    .size(px(ITEM))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(open, |item| item.bg(theme.glass))
                    .hover(|style| style.bg(theme.glass))
                    .role(gpui::Role::Button)
                    .aria_label("New version of Panorama")
                    .aria_expanded(open)
                    .on_click(
                        cx.listener(|shell, _, window, cx| shell.open_update(false, window, cx)),
                    )
                    .child(
                        svg()
                            .path("download.svg")
                            .size(px(GLYPH))
                            .text_color(theme.ink),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(10.0))
                            .right(px(9.0))
                            .size(px(8.0))
                            .rounded_full()
                            .border_1()
                            .border_color(theme.canvas)
                            .bg(theme.ink),
                    ),
                &self.update,
                theme,
                view.active,
                view.keyboard,
                ITEM * 0.5,
                window,
            ))
    }

    /// Watch party, last in the list.
    fn party_item(
        &self,
        entry: PartyEntry,
        open: bool,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<AppShell>,
    ) -> Div {
        let theme = view.theme;
        div()
            .w(px(SIDEBAR_WIDTH))
            .h(px(ITEM))
            .flex()
            .items_center()
            .justify_center()
            .child(focus_ring(
                div()
                    .id("sidebar-party")
                    .relative()
                    .size(px(ITEM))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(open, |item| item.bg(theme.glass))
                    .hover(|style| style.bg(theme.glass))
                    .role(gpui::Role::Button)
                    .aria_label(entry.label())
                    .aria_expanded(open)
                    .on_click(cx.listener(move |shell, _, window, cx| match entry {
                        PartyEntry::Join => shell.toggle_join(window, cx),
                        PartyEntry::SignIn => shell.open_login(window, cx),
                        PartyEntry::Open => shell.open_party_panel(window, cx),
                    }))
                    .child(
                        svg()
                            .path(entry.icon())
                            .size(px(GLYPH))
                            .text_color(if open { theme.ink } else { theme.ink_muted }),
                    ),
                &self.join,
                theme,
                view.active,
                view.keyboard,
                ITEM * 0.5,
                window,
            ))
    }
}

/// Gap between items in the list.
const ITEM_GAP: f32 = space::px(space::SM);
/// Gap between the update item and the avatar under it.
const UPDATE_GAP: f32 = 8.0;

/// The watch party item's place in the list: just above Settings, which stays last.
const PARTY_SLOT: usize = Destination::ALL.len() - 1;

/// Where the watch party item sits in the list, which is centred down the window. The join
/// popover anchors to it.
pub fn join_bounds(viewport: Size<Pixels>) -> Bounds<Pixels> {
    let count = Destination::ALL.len() as f32 + 1.0;
    let list = count * ITEM + (count - 1.0) * ITEM_GAP;
    let top = (f32::from(viewport.height) - list) * 0.5;
    bounds(
        point(
            px((SIDEBAR_WIDTH - ITEM) * 0.5),
            px(top + PARTY_SLOT as f32 * (ITEM + ITEM_GAP)),
        ),
        size(px(ITEM), px(ITEM)),
    )
}

/// Where the update item sits: just above the avatar.
pub fn update_bounds(viewport: Size<Pixels>) -> Bounds<Pixels> {
    let avatar = avatar_bounds(viewport);
    bounds(
        point(
            px((SIDEBAR_WIDTH - ITEM) * 0.5),
            avatar.origin.y - px(UPDATE_GAP + ITEM),
        ),
        size(px(ITEM), px(ITEM)),
    )
}

/// Gap between the avatar and the window's bottom edge.
pub const AVATAR_INSET: f32 = space::px(space::XL);

/// The one source of the avatar geometry. The sidebar paints the avatar here and the account
/// menu anchors to it.
pub fn avatar_bounds(viewport: Size<Pixels>) -> Bounds<Pixels> {
    let diameter = 40.0;
    bounds(
        point(
            px((SIDEBAR_WIDTH - diameter) * 0.5),
            viewport.height - px(AVATAR_INSET + diameter),
        ),
        size(px(diameter), px(diameter)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn avatar_sits_in_the_bottom_of_the_sidebar() {
        let avatar = avatar_bounds(size(px(1280.0), px(800.0)));
        assert_eq!(avatar.origin, point(px(20.0), px(736.0)));
        assert_eq!(avatar.size, size(px(40.0), px(40.0)));
        assert_eq!(avatar.bottom(), px(776.0));
    }

    #[test]
    fn the_party_item_stays_and_does_what_fits() {
        assert_eq!(PartyEntry::for_session(false, false), PartyEntry::SignIn);
        assert_eq!(PartyEntry::for_session(true, false), PartyEntry::Join);
        assert_eq!(PartyEntry::for_session(true, true), PartyEntry::Open);
        assert_eq!(PartyEntry::Join.label(), "Join watch party");
        assert_eq!(PartyEntry::Open.label(), "Watch party");
    }

    #[test]
    fn the_party_items_draw_bundled_icons() {
        use gpui::AssetSource;
        for entry in [PartyEntry::Join, PartyEntry::Open] {
            let icon = crate::assets::Assets.load(entry.icon()).unwrap();
            assert!(icon.is_some(), "{} is not bundled", entry.icon());
        }
    }

    #[test]
    fn the_party_item_sits_above_settings_in_the_centred_list() {
        assert_eq!(Destination::ALL[PARTY_SLOT], Destination::Settings);
        let viewport = size(px(1280.0), px(800.0));
        let item = join_bounds(viewport);
        let count = Destination::ALL.len() as f32 + 1.0;
        let list = count * ITEM + (count - 1.0) * ITEM_GAP;
        let first = item.origin.y - px(PARTY_SLOT as f32 * (ITEM + ITEM_GAP));
        assert_eq!(first + px(list * 0.5), px(400.0));
        assert_eq!(item.center().x, avatar_bounds(viewport).center().x);
    }

    #[test]
    fn the_update_item_sits_just_above_the_avatar() {
        let viewport = size(px(1280.0), px(800.0));
        let update = update_bounds(viewport);
        let avatar = avatar_bounds(viewport);
        assert_eq!(update.bottom() + px(UPDATE_GAP), avatar.origin.y);
        assert_eq!(update.center().x, avatar.center().x);
        assert!(update.origin.y > join_bounds(viewport).bottom());
    }
}
