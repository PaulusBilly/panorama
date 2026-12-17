//! A menu: a `surface` panel above the page, holding rows of choices and optional group names.
//! The account menu and the catalog menu use it.
//!
//! The caller owns position, opening and closing, focus, keys and what a row does. Only one menu
//! is open at a time, and opening one closes any hover card.
use crate::theme::{Theme, Typography, elevation, space};
use gpui::{Div, SharedString, div, prelude::*, px, svg};

/// Shortest row.
pub const ROW: f32 = 40.0;
/// Size of the check and width of its lane.
const CHECK: f32 = 16.0;

/// The panel. Rows sit `XS` in from its edge, so their wash never touches it.
pub fn panel() -> Div {
    let theme = Theme::default();
    div()
        .p(space::XS)
        .bg(theme.surface)
        .text_color(theme.ink)
        .shadow(elevation::menu_shadow(theme))
        .occlude()
}

/// Names the rows under it, such as the addon a group of catalogs comes from.
pub fn group(name: impl Into<SharedString>) -> Div {
    div()
        .px(space::MD)
        .pt(space::SM)
        .pb(space::XS)
        .caption()
        .text_color(Theme::default().ink_muted)
        .truncate()
        .child(name.into())
}

/// A row. `selected` marks the current choice with a wash and a check; `active` is the row the
/// arrow keys are on. Don't set a hover on the element: GPUI allows one, and this sets it.
pub fn item<E>(element: E, label: impl Into<SharedString>, selected: bool, active: bool) -> E
where
    E: Styled + InteractiveElement + ParentElement + FluentBuilder,
{
    let theme = Theme::default();
    element
        .min_h(px(ROW))
        .px(space::MD)
        .flex()
        .items_center()
        .gap(space::MD)
        .label()
        .cursor_pointer()
        .when(selected, |row| row.bg(theme.selected))
        .when(!selected && active, |row| row.bg(theme.hover))
        .when(!selected, |row| row.hover(|style| style.bg(theme.hover)))
        .child(div().flex_1().min_w_0().truncate().child(label.into()))
        .child(div().flex_none().size(px(CHECK)).when(selected, |lane| {
            lane.child(
                svg()
                    .path("check.svg")
                    .size(px(CHECK))
                    .text_color(theme.ink),
            )
        }))
}
