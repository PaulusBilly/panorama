//! A film's rating as the hover ticket and the film page show it: the logo of whose it is, and the
//! value.
use crate::{
    ratings::Rating,
    theme::{Theme, Typography, space, typography::BODY},
};
use gpui::{Div, Img, div, img, prelude::*, px, svg};

/// Width and height of the logos, set for a 12px label. Letterboxd's dots are as tall as its
/// capitals; IMDb's badge is taller so its letters stay readable, and the tomato with it.
const LETTERBOXD: (f32, f32) = (9.0 * 378.0 / 140.0, 9.0);
const IMDB: (f32, f32) = (12.0 * 575.0 / 289.83, 12.0);
const TOMATO: (f32, f32) = (13.0, 13.0);
/// The logos beside a value in body text rather than over it.
const INLINE_SCALE: f32 = 7.0 / 6.0;
/// From this share of critics on, Rotten Tomatoes calls a title fresh.
const FRESH: u8 = 60;
const STAR: f32 = 12.0;

/// The source's logo, in its own colours.
pub fn logo(rating: &Rating) -> Img {
    scaled_logo(rating, 1.0)
}

fn scaled_logo(rating: &Rating, scale: f32) -> Img {
    let (path, (width, height)) = match *rating {
        Rating::Letterboxd(_) => ("letterboxd.svg", LETTERBOXD),
        Rating::Imdb(_) => ("imdb.svg", IMDB),
        Rating::Tomatoes(percent) if percent >= FRESH => ("tomato-fresh.svg", TOMATO),
        Rating::Tomatoes(_) => ("tomato-rotten.svg", TOMATO),
    };
    img(path).w(px(width * scale)).h(px(height * scale))
}

/// A star and the number, or the share of critics, which is no score and takes no star. One line
/// of body text high.
pub fn value(rating: &Rating, theme: Theme) -> Div {
    let line = div()
        .h(px(BODY.size * BODY.line_height))
        .flex()
        .items_center()
        .gap(space::XS)
        .body()
        .text_color(theme.ink)
        .whitespace_nowrap();
    match *rating {
        Rating::Letterboxd(number) | Rating::Imdb(number) => line
            .child(
                svg()
                    .path("star-filled.svg")
                    .size(px(STAR))
                    .text_color(theme.ink),
            )
            .child(format!("{number:.1}")),
        Rating::Tomatoes(percent) => line.child(format!("{percent}%")),
    }
}

/// Ratings in one line, each logo beside its value.
pub fn row(ratings: &[Rating], theme: Theme) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(space::LG)
        .gap_y(space::SM)
        .children(ratings.iter().map(|rating| {
            div()
                .flex()
                .items_center()
                .gap(space::SM)
                .child(scaled_logo(rating, INLINE_SCALE))
                .child(value(rating, theme))
        }))
}
