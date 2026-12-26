use crate::assets::Weighted;
use crate::theme::space;
use crate::{
    film_grid::{GridHost, NextCard, PreviousCard},
    hero,
    home_layout::{Grid, ViewSettings},
    image_cache::CachedImage,
    theme::{Theme, Typography, focus_ring, typography::CARD_CREDITS},
    transition::bezier,
    ui::{film_credit, film_title},
    zoom::CardArt,
};
use gpui::{
    Context, Div, FocusHandle, FontWeight, Window, div, linear_color_stop, linear_gradient,
    prelude::*, px, relative,
};
use panorama_core::addons::FilmDetails;
use std::{cell::Cell, rc::Rc, time::Instant};

/// Resources and interaction state for one fixed-size tile.
pub struct CardProps<'a> {
    pub(crate) films: &'a std::sync::Arc<[FilmDetails]>,
    pub(crate) image: Option<CachedImage>,
    pub(crate) poster: bool,
    pub(crate) unavailable: bool,
    pub(crate) focus: &'a FocusHandle,
    /// A line over the title, such as a festival result.
    pub(crate) note: Option<&'a str>,
    /// How visible the title and credits are; held back on a card just landed on.
    pub(crate) caption: f32,
    /// A trailer that shrank back onto this card, over its still.
    pub(crate) trailer: Option<Div>,
    pub(crate) index: usize,
}

pub fn fade_in(image: &CachedImage, reduced: bool) -> f32 {
    if reduced {
        return 1.0;
    }
    bezier(
        (Instant::now().duration_since(image.loaded).as_secs_f32()
            / crate::theme::DURATION_STANDARD.as_secs_f32())
        .min(1.0),
        crate::theme::EASE_EDITORIAL,
    )
}

/// Render image, fades, credits and a full-tile focusable details button.
pub fn render<V: GridHost>(
    props: CardProps<'_>,
    grid: Grid,
    view: ViewSettings,
    window: &Window,
    cx: &mut Context<V>,
) -> Div {
    let theme = view.theme;
    let height = grid.height();
    let index = props.index;
    let film = props.films.get(index);
    let zoom = props
        .image
        .as_ref()
        .map(|image| (image.image.clone(), props.poster));
    let mut tile = div()
        .relative()
        .w(px(grid.width))
        .h(px(height))
        .flex_shrink_0()
        .overflow_hidden()
        .bg(if props.unavailable {
            theme.artwork_empty
        } else {
            theme.surface
        });
    if let Some(image) = props.image {
        let fade = fade_in(&image, view.reduced);
        tile = tile
            .child(hero::cover(image.image, (grid.width, height), props.poster, 1.0).opacity(fade));
    }
    tile = tile.children(props.trailer);
    let fade = theme
        .scrim
        .opacity(if film.is_some() { 0.58 } else { 0.28 });
    tile = tile.child(
        div()
            .absolute()
            .bottom_0()
            .left_0()
            .w_full()
            .h(relative(0.46))
            .bg(linear_gradient(
                180.0,
                linear_color_stop(fade.opacity(0.0), 0.0),
                linear_color_stop(fade, 1.0),
            )),
    );
    if let Some(film) = film {
        tile =
            tile.child(caption(film, props.note, 1.0, view.reduced, theme).opacity(props.caption));
        let films = props.films.clone();
        let note = props.note.map(str::to_owned);
        let on_screen = Rc::new(Cell::new(gpui::Bounds::default()));
        tile = tile.child(
            gpui::canvas(
                {
                    let on_screen = on_screen.clone();
                    move |bounds, _, _| on_screen.set(bounds)
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        );
        let button = focus_ring(
            div()
                .id(("film-card", index))
                .key_context("PanoramaCard")
                .on_action(cx.listener(move |host: &mut V, _: &NextCard, window, cx| {
                    host.focus_card(index, true, window, cx)
                }))
                .on_action(
                    cx.listener(move |host: &mut V, _: &PreviousCard, window, cx| {
                        host.focus_card(index, false, window, cx)
                    }),
                )
                .absolute()
                .inset_0()
                .cursor_pointer()
                .role(gpui::Role::Button)
                .aria_label(format!("Open details for {}", film.name))
                .on_hover(cx.listener(move |host: &mut V, over, window, cx| {
                    let over = *over && !host.previews_blocked();
                    host.film_grid().hover(index, over);
                    if over {
                        host.hover_card(index, window, cx);
                    }
                    cx.notify();
                }))
                .on_click(cx.listener(move |host: &mut V, _, window, cx| {
                    host.film_grid().hover(index, false);
                    let target = &films[index];
                    let Some((image, poster)) = zoom.clone() else {
                        return host.open_film(target.clone(), window, cx);
                    };
                    let card = CardArt {
                        film: target.clone(),
                        image,
                        poster,
                        bounds: on_screen.get(),
                        rest: on_screen.get(),
                        lift: 0.0,
                        note: note.clone(),
                    };
                    host.zoom_film(target.clone(), card, window, cx)
                })),
            props.focus,
            theme,
            view.active,
            view.keyboard,
            0.0,
            window,
        )
        .absolute();
        tile = tile
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .border_1()
                    .border_color(theme.image_outline),
            )
            .child(button);
    }
    tile
}

/// The year a film or series came out: "2012" for a show running since then ("2012–") or one
/// that ended ("2012–2016"); other release text as the addon sent it.
pub fn first_year(film: &FilmDetails) -> Option<String> {
    let info = film.release_info.as_deref()?.trim();
    let first = info.split(['–', '-']).next().unwrap_or(info).trim();
    (!first.is_empty()).then(|| first.to_owned())
}

#[test]
fn a_series_shows_only_the_year_it_began() {
    let mut film = crate::fixtures::films()[0].clone();
    for (info, year) in [
        ("2012–", Some("2012")),
        ("2008–2013", Some("2008")),
        ("2001-2003", Some("2001")),
        ("2024", Some("2024")),
        ("TBA", Some("TBA")),
        ("", None),
    ] {
        film.release_info = Some(info.into());
        assert_eq!(first_year(&film).as_deref(), year, "{info}");
    }
}

/// Title and credits pinned to the bottom of a tile, at fixed sizes like MUBI's cards, with
/// an optional `note` over the title; a series without one is labelled "Series" there.
/// `shown` is how far the director and year line under the title is out: its opacity and height.
pub fn caption(
    film: &FilmDetails,
    note: Option<&str>,
    shown: f32,
    reduced: bool,
    theme: Theme,
) -> Div {
    let show = matches!(
        film.kind,
        panorama_core::addons::Kind::Series | panorama_core::addons::Kind::Anime
    );
    let note = note.or(show.then_some("Series"));
    let credits = div()
        .flex()
        .min_w_0()
        .gap(space::XS)
        .card_credits()
        .when_some(crate::missing_credits::names(film), |row, names| {
            row.child(
                div()
                    .min_w_0()
                    .truncate()
                    .weight(FontWeight::MEDIUM)
                    .child(film_credit(&names.join(", "))),
            )
        })
        .when_some(
            crate::missing_credits::country(film)
                .as_deref()
                .and_then(panorama_core::addons::country_name),
            |row, country| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme.ink)
                        .font_features(gpui::FontFeatures(std::sync::Arc::new(vec![
                            ("tnum".into(), 1),
                            ("kern".into(), 1),
                        ])))
                        .child(film_credit(&country)),
                )
            },
        )
        .when_some(first_year(film), |row, year| {
            row.child(
                div()
                    .flex_shrink_0()
                    .text_color(theme.ink)
                    .font_features(gpui::FontFeatures(std::sync::Arc::new(vec![
                        ("tnum".into(), 1),
                        ("kern".into(), 1),
                    ])))
                    .child(film_credit(&year)),
            )
        });
    div()
        .absolute()
        .bottom_0()
        .left_0()
        .w_full()
        .px(space::LG)
        .pb(space::LG)
        .pt(space::XL)
        .flex()
        .flex_col()
        .gap(space::XXS)
        .text_color(theme.ink)
        .when_some(note, |caption, note| {
            caption.child(div().label().truncate().child(note.to_string()))
        })
        .child(
            div()
                .card_title()
                .line_clamp(2)
                .child(film_title(&film.name)),
        )
        // Hidden credits give up their line, so the title settles onto whatever is below.
        .child(
            credits
                .max_h(px(CARD_CREDITS.size * CARD_CREDITS.line_height * shown))
                .opacity(shown * crate::missing_credits::arrived(film, reduced)),
        )
}
