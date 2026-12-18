//! The track and knob of an on/off switch. The row around it owns the label, focus and click;
//! this owns how on and off look, so every switch in Panorama is one size and one colour.
//!
//! On is ink, like every other selection; the accent is kept for the main action. Off is an
//! `input_border` track, which keeps 3:1 against any surface.
use crate::theme::{Theme, space};
use gpui::{Div, ParentElement, Styled, div, prelude::FluentBuilder, px};

pub fn switch(on: bool) -> Div {
    let theme = Theme::default();
    div()
        .flex_none()
        .flex()
        .w(px(36.0))
        .h(px(20.0))
        .p(space::XXS)
        .rounded_full()
        .bg(if on {
            theme.selected_solid
        } else {
            theme.input_border
        })
        .when(on, |track| track.justify_end())
        .child(div().size(px(16.0)).rounded_full().bg(if on {
            theme.on_selected_solid
        } else {
            theme.ink
        }))
}
