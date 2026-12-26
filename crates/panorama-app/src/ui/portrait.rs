//! A person's portrait: black and white, so photos shot every which way read as one set, with
//! their initials in its place when there is no photo.
use crate::{
    grid_page::{columns, span},
    theme::{Column, Theme, Typography, space, typography::TypeStyle},
    ui::browse_title,
};
use gpui::{Div, ObjectFit, RenderImage, StyledImage, div, img, prelude::*, px};
use std::sync::Arc;

/// Narrowest portrait in Cast & Crew. Wide screens add cards rather than growing them, so they
/// stay near this size everywhere.
const CARD_MIN: f32 = 190.0;
/// Most portraits across, enough for a 4K window.
const CARDS_MAX: usize = 12;
/// Portrait height over width.
const RATIO: f32 = 1.16;

/// How many whole portraits fill `col`, as in Cast & Crew.
pub fn across(col: Column) -> usize {
    columns(col.width, CARD_MIN, col.gap, CARDS_MAX)
}

/// A portrait's size in Cast & Crew, in Explore's directors and on that person's own page.
pub fn card(col: Column) -> (f32, f32) {
    let width = span(col.width, across(col), col.gap);
    (width, (width * RATIO).round())
}

/// What a portrait has to show.
pub enum Photo {
    Ready(Arc<RenderImage>),
    /// On its way: the frame stays blank, so initials never flash before a photo.
    Coming,
    None,
}

/// First and last initials, in capitals.
pub fn initials(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    [words.first(), words.last().filter(|_| words.len() > 1)]
        .into_iter()
        .flatten()
        .filter_map(|word| word.chars().next())
        .flat_map(char::to_uppercase)
        .collect()
}

/// `size` wide and high, with a film card's hairline around it; `style` sets the initials.
pub fn portrait(name: &str, photo: Photo, size: (f32, f32), style: TypeStyle) -> Div {
    let theme = Theme::default();
    let frame = div()
        .relative()
        .flex_none()
        .w(px(size.0))
        .h(px(size.1))
        .overflow_hidden()
        .bg(theme.surface_strong)
        .flex()
        .items_center()
        .justify_center();
    let frame = match photo {
        Photo::Ready(image) => frame.child(
            img(image)
                .size_full()
                .object_fit(ObjectFit::Cover)
                .grayscale(true),
        ),
        Photo::Coming => frame,
        Photo::None => frame.child(
            style
                .apply(div())
                .text_color(theme.ink_muted)
                .child(initials(name)),
        ),
    };
    frame.child(
        div()
            .absolute()
            .inset_0()
            .border_1()
            .border_color(theme.image_outline),
    )
}

/// Under a portrait in a grid: the name, underlined while its `group` is hovered, over a quieter
/// line.
pub fn caption(group: &'static str, name: &str, under: Option<String>) -> Div {
    let theme = Theme::default();
    div()
        .pt(space::SM)
        .pr(space::SM)
        .flex()
        .flex_col()
        .gap(space::XXS)
        .child(
            div()
                .label()
                .text_color(theme.ink)
                .line_clamp(2)
                .group_hover(group, |style| style.underline())
                .child(browse_title(name)),
        )
        .children(under.map(|under| {
            div()
                .caption()
                .text_color(theme.ink_muted)
                .child(browse_title(&under))
        }))
}

#[cfg(test)]
mod tests {
    use super::{CARD_MIN, across, card, initials};
    use crate::theme::Column;

    #[test]
    fn five_portraits_cross_the_1440_window_and_fewer_a_narrow_one() {
        for (window, count) in [
            (960.0, 3),
            (1024.0, 3),
            (1280.0, 5),
            (1440.0, 5),
            (1920.0, 7),
        ] {
            let col = Column::at(window);
            assert_eq!(across(col), count, "{window}");
            assert!(card(col).0 >= CARD_MIN, "{window}");
        }
    }

    #[test]
    fn initials_take_the_first_and_last_names() {
        assert_eq!(initials("Wim Wenders"), "WW");
        assert_eq!(initials("Florian Henckel von Donnersmarck"), "FD");
        assert_eq!(initials("Celia Rowlson-Hall"), "CR");
        assert_eq!(initials("madonna"), "M");
        assert_eq!(initials("  "), "");
    }
}
