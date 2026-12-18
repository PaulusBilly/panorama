//! How far through a film, an episode or a download. Played or done is ink, the rest a pale
//! track; progress is information, not an action, so it never takes the accent.
use crate::theme::{Theme, palette::white};
use gpui::{Div, ParentElement, Styled, div, px, relative};

fn track() -> gpui::Rgba {
    white(0.28)
}

/// Along an artwork card's bottom edge: flat, 3px, the full width of the card. Place it in a
/// relatively positioned card.
pub fn card_edge(fraction: f32) -> Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(3.0))
        .bg(track())
        .child(
            div()
                .h_full()
                .w(relative(fraction.clamp(0.0, 1.0)))
                .bg(Theme::default().ink),
        )
}

/// Inline in a button or a dialog: 4px with round ends. A started bar shows at least a dot.
/// The caller sets the width.
pub fn inline(fraction: f32) -> Div {
    div()
        .h(px(4.0))
        .rounded_full()
        .overflow_hidden()
        .bg(track())
        .child(
            div()
                .h_full()
                .w(relative(fraction.clamp(0.0, 1.0)))
                .min_w(px(4.0))
                .rounded_full()
                .bg(Theme::default().ink),
        )
}
