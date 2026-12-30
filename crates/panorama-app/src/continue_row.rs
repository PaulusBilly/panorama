use crate::a11y::Spoken;
use crate::theme::Place;
use crate::theme::space;
use crate::{
    carousel::Carousel,
    continue_watching::ContinueCard,
    film_card::{caption, fade_in},
    film_grid::{GridHost, NextCard, PreviousCard, artwork},
    hero,
    home_layout::{Grid, ViewSettings},
    image_cache::ImageCache,
    routes::home::Home,
    services::Services,
    theme::{focus_ring, typography::LABEL},
    ui::browse_title,
    zoom::CardArt,
};
use gpui::{
    App, Context, Div, Entity, FocusHandle, Window, div, linear_color_stop, linear_gradient,
    prelude::*, px, relative,
};
use std::{cell::Cell, rc::Rc, sync::Arc};

const HEADING_GAP: f32 = space::px(space::SM);

/// The main grid's tile, so both sit on the same columns.
pub fn card_size(view: ViewSettings) -> (f32, f32) {
    let grid = Grid::fit(view.column());
    (grid.width, grid.height())
}

/// Distance from one card's left edge to the next.
fn pitch(view: ViewSettings) -> f32 {
    Grid::fit(view.column()).pitch()
}

/// The Continue row, a [`Carousel`] that runs the full window width, so cards scrolled past
/// stay visible in the gutter and fade toward the sidebar.
#[derive(Default)]
pub struct ContinueRow {
    pub rail: Carousel,
    pub cards: Vec<FocusHandle>,
    /// The card a film page just landed on, set by Home each frame.
    pub quiet: Option<crate::zoom::Quiet>,
}

impl ContinueRow {
    /// The pointer scrolled the row: let it move freely and settle once it stops.
    pub fn wheel(&mut self) {
        self.rail.wheel();
    }

    /// Glide so card `index` sits on the column's left edge, or as near as the row allows.
    pub fn show(&mut self, index: usize, view: ViewSettings) {
        self.rail.show(index, pitch(view));
    }

    /// Frames are needed while the row waits to settle or glides.
    pub fn moving(&self, reduced: bool) -> bool {
        self.rail.moving(reduced)
    }

    pub fn sync(&mut self, len: usize, cx: &mut App) {
        self.cards.resize_with(len, || cx.focus_handle());
    }

    pub fn height(view: ViewSettings) -> f32 {
        LABEL.size * LABEL.line_height + HEADING_GAP + card_size(view).1
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        cards: &[ContinueCard],
        view: ViewSettings,
        images: &Entity<ImageCache>,
        services: Option<&Arc<Services>>,
        visible: bool,
        window: &Window,
        cx: &mut Context<Home>,
    ) -> Div {
        let size = card_size(view);
        let pitch = pitch(view);
        self.rail.settle(pitch, view.reduced);
        let theme = view.theme;
        let col = view.column();
        // Full window width from x = 0; a leading spacer puts the first card on the column.
        let mut row = div()
            .id("continue-cards")
            .flex()
            .card_gap()
            .ring_room()
            .w(px(view.width))
            .overflow_x_scroll()
            // Only sideways gestures move the row, so scrolling down over it moves the page.
            .restrict_scroll_to_axis()
            .track_scroll(&self.rail.scroll)
            .on_scroll(cx.listener(|home, _, _, cx| {
                home.row.wheel();
                cx.notify();
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(col.left - col.gap))
                    .h(px(size.1)),
            );
        for (index, (card, focus)) in cards.iter().zip(&self.cards).enumerate() {
            let (image, poster, _) =
                artwork(images, services, &card.film, size, visible, window, cx);
            if visible {
                crate::missing_credits::want(&card.film, services, window, cx);
            }
            row = row.child(self.card(
                card,
                index,
                image.map(|i| (i, poster)),
                focus,
                view,
                window,
                cx,
            ));
        }
        // The right gutter, so the last card stops where the column does.
        row = row.child(
            div()
                .flex_shrink_0()
                .w(px((view.width - col.left - col.width - col.gap).max(0.0)))
                .h(px(size.1)),
        );
        div()
            .flex()
            .flex_col()
            .child(
                LABEL
                    .apply(div())
                    .id("continue-heading")
                    .titled("Continue", 2)
                    .at_column(col)
                    .mb(px(HEADING_GAP))
                    .text_color(theme.ink)
                    .child(browse_title("Continue")),
            )
            .child(crate::carousel::controls(
                "continue-arrow",
                row,
                &self.rail,
                view.column(),
                view,
                None,
                |home: &mut Home| &mut home.row.rail,
                cx,
            ))
    }

    #[allow(clippy::too_many_arguments)]
    fn card(
        &self,
        card: &ContinueCard,
        index: usize,
        image: Option<(crate::image_cache::CachedImage, bool)>,
        focus: &FocusHandle,
        view: ViewSettings,
        window: &Window,
        cx: &mut Context<Home>,
    ) -> Div {
        let theme = view.theme;
        let film = card.film.clone();
        let size = card_size(view);
        let on_screen = Rc::new(Cell::new(gpui::Bounds::default()));
        let note = card.note();
        let zoom_note = note.clone();
        let zoom = image
            .as_ref()
            .map(|(image, poster)| (image.image.clone(), *poster));
        let mut tile = div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .bg(theme.artwork_empty);
        if let Some((image, poster)) = image {
            let fade = fade_in(&image, view.reduced);
            tile = tile.child(hero::cover(image.image, size, poster, 1.0).opacity(fade));
        }
        tile = tile.children(crate::trailer_preview::Handoff::landed(
            self.quiet.as_ref(),
            &card.film.id,
            size,
            window,
            cx,
        ));
        let label = match &note {
            Some(note) if card.up_next => format!("Open details for {}. {note}", film.name),
            _ => {
                let percent = (card.progress * 100.0).round() as u32;
                format!("Open details for {}, {percent}% watched", film.name)
            }
        };
        let button = focus_ring(
            div()
                .id(("continue-card", index))
                .key_context("PanoramaCard")
                .on_action(cx.listener(move |home, _: &NextCard, window, cx| {
                    home.step_row(index, true, window, cx)
                }))
                .on_action(cx.listener(move |home, _: &PreviousCard, window, cx| {
                    home.step_row(index, false, window, cx)
                }))
                .absolute()
                .inset_0()
                .cursor_pointer()
                .role(gpui::Role::Button)
                .aria_label(label)
                .on_click({
                    let on_screen = on_screen.clone();
                    cx.listener(move |home, _, window, cx| match zoom.clone() {
                        Some((image, poster)) => {
                            let card = CardArt {
                                film: (*film).clone(),
                                image,
                                poster,
                                bounds: on_screen.get(),
                                rest: on_screen.get(),
                                lift: 0.0,
                                note: zoom_note.clone(),
                            };
                            home.zoom_film((*film).clone(), card, window, cx)
                        }
                        None => home.open_film((*film).clone(), window, cx),
                    })
                }),
            focus,
            theme,
            view.active,
            view.keyboard,
            0.0,
            window,
        )
        .absolute()
        .inset_0();
        // The grid tile's scrim and caption, with progress as a hairline along the bottom edge.
        let fade = theme.scrim.opacity(0.58);
        let tile = tile
            .child(
                gpui::canvas(move |bounds, _, _| on_screen.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(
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
            )
            .child(
                caption(&card.film, note.as_deref(), 1.0, view.reduced, theme).opacity(
                    crate::zoom::caption_opacity(self.quiet.as_ref(), &card.film.id),
                ),
            )
            .children((!card.up_next).then(|| crate::ui::progress::card_edge(card.progress)))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .border_1()
                    .border_color(theme.image_outline),
            );
        div()
            .relative()
            .flex_shrink_0()
            .w(px(size.0))
            .h(px(size.1))
            .child(tile)
            .child(button)
    }
}
