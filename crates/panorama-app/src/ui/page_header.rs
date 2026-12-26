//! A page's name at the top of its column, with the tabs that split the page under it.
use crate::{
    a11y::Spoken,
    theme::{Theme, space, typography::display},
    ui::browse_title,
};
use gpui::{Div, div, prelude::*};

/// The page's name in `display` capitals for a window `width` wide.
pub fn page_header(width: f32, title: &'static str) -> Div {
    div().child(
        display(width)
            .apply(div())
            .id(title)
            .titled(title, 1)
            .text_color(Theme::default().ink)
            .child(browse_title(title)),
    )
}

/// [`page_header`] over the page's own [`crate::tab_strip::strip`], whose labels are capitals too.
pub fn page_header_tabs(width: f32, title: &'static str, strip: Div) -> Div {
    page_header(width, title).child(div().mt(space::LG).child(strip))
}
