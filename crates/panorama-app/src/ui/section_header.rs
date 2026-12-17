//! The name over a block of content, with an optional note at its trailing edge.
//!
//! [`section`] heads a page's sections (Settings, Addons); [`group`] heads a group inside a
//! panel (the lobby's People and Source, the player's Audio and Video). Sentence case, never an
//! overline in capitals. The caller adds any rule above a group.
use crate::theme::{Theme, Typography, space};
use gpui::{Div, SharedString, div, prelude::*};

/// A page section's name in `heading`, `XXL` below what came before. An `aside` such as a
/// count sits at the trailing edge in `label` `ink_muted`.
pub fn section(title: impl Into<SharedString>, aside: Option<SharedString>) -> Div {
    let theme = Theme::default();
    div()
        .mt(space::XXL)
        .flex()
        .items_baseline()
        .justify_between()
        .gap(space::MD)
        .child(div().heading().text_color(theme.ink).child(title.into()))
        .when_some(aside, |row, aside| {
            row.child(div().label().text_color(theme.ink_muted).child(aside))
        })
}

/// A group's name inside a panel in `caption` `ink_muted`, with an `aside` in `caption` `ink`.
pub fn group(title: impl Into<SharedString>, aside: Option<SharedString>) -> Div {
    let theme = Theme::default();
    div()
        .flex()
        .items_baseline()
        .justify_between()
        .gap(space::MD)
        .child(
            div()
                .caption()
                .text_color(theme.ink_muted)
                .child(title.into()),
        )
        .when_some(aside, |row, aside| {
            row.child(div().caption().text_color(theme.ink).child(aside))
        })
}
