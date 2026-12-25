//! A name or genre inside running text that opens its own page.
use gpui::{Div, ElementId, SharedString, Stateful, div, prelude::*};

use crate::theme::Theme;

/// `text` in the type it sits in, `label` read out in full. It underlines and takes full ink
/// under the pointer. The caller adds the click and, where the link can be tabbed to, the ring.
pub fn text_link(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(gpui::Role::Link)
        .aria_label(label)
        .min_w_0()
        .cursor_pointer()
        .hover(|style| style.underline().text_color(Theme::default().ink))
        .child(text.into())
}
