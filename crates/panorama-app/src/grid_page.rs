//! What Explore and a person's page share: a scrolling page whose film grid sits under a header
//! as tall as its text, and opening a card found on TMDB.
use crate::{
    app::AppShell,
    film_grid::{
        FilmGrid,
        sections::{Layout, Section, moved},
    },
    home_layout::{Grid, ViewSettings},
};
use gpui::{App, ScrollHandle, WeakEntity, Window, canvas, point, prelude::*, px};
use panorama_core::addons::FilmDetails;
use std::{cell::Cell, rc::Rc, sync::Arc};

/// How many `min`-wide items fit across `width`, at least two and at most `max`.
pub fn columns(width: f32, min: f32, gap: f32, max: usize) -> usize {
    (((width + gap) / (min + gap)).floor() as usize).clamp(2, max)
}

/// The width of each of `count` items `gap` apart across `width`.
pub fn span(width: f32, count: usize, gap: f32) -> f32 {
    (width - gap * (count - 1) as f32) / count as f32
}

/// Where the grid starts down the scrolled content, measured as it paints.
#[derive(Clone)]
pub struct Top(Rc<Cell<f32>>);

impl Default for Top {
    /// A guess for the first frame; the grid draws a row more than shows, which covers it.
    fn default() -> Self {
        Self(Rc::new(Cell::new(320.0)))
    }
}

impl Top {
    /// The grid's top edge relative to the viewport's, for `FilmGrid::render_rows`.
    pub fn offset(&self, scroll: &ScrollHandle) -> f32 {
        self.0.get() + f32::from(scroll.offset().y)
    }

    /// The grid's top edge in the content.
    pub fn content(&self) -> f32 {
        self.0.get()
    }

    /// Put this directly above the grid, in its parent.
    pub fn marker(&self, scroll: &ScrollHandle) -> impl IntoElement + use<> {
        let (top, scroll) = (self.0.clone(), scroll.clone());
        canvas(
            move |bounds, window, _| {
                let found = f32::from(bounds.origin.y - scroll.offset().y);
                if (found - top.replace(found)).abs() > 1.0 {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .w_full()
        .h(px(0.0))
    }
}

/// Puts the films that `arrived` in the grid, between the ones it shows. They wait while a card
/// they would move is lifted; otherwise what is on screen stays where it is.
pub fn land(
    grid: &mut FilmGrid,
    arrived: &mut Option<Arc<[FilmDetails]>>,
    at: (&Top, &ScrollHandle),
    view: ViewSettings,
    window: &Window,
    cx: &mut App,
) {
    let mut grouped = arrived.take().map(|films| (films, Arc::from([])));
    land_sections(grid, &mut grouped, at, view, window, cx);
    *arrived = grouped.map(|(films, _)| films);
}

/// Films and the headings they go under.
pub type Grouped = (Arc<[FilmDetails]>, Arc<[Section]>);

/// [`land`] for films under headings.
pub fn land_sections(
    grid: &mut FilmGrid,
    arrived: &mut Option<Grouped>,
    (top, scroll): (&Top, &ScrollHandle),
    view: ViewSettings,
    window: &Window,
    cx: &mut App,
) {
    let Some((films, sections)) =
        arrived.take_if(|(films, sections)| !grid.sections_move_lifted(films, sections))
    else {
        return;
    };
    let shape = Grid::fit(view.column());
    let past = -top.offset(scroll);
    let shift = (past > 0.0)
        .then(|| {
            grid.held(window)
                .unwrap_or_else(|| Layout::new(&grid.sections, grid.len(), shape).at(past))
        })
        .and_then(|anchor| {
            moved(
                (&grid.films, &grid.sections),
                (&films, &sections),
                anchor,
                shape,
            )
        });
    grid.grow_sections(films, sections, cx);
    if let Some(shift) = shift.filter(|shift| *shift != 0.0) {
        let offset = scroll.offset();
        scroll.set_offset(point(offset.x, px((f32::from(offset.y) - shift).min(0.0))));
    }
}

/// The view settings of history entry `id`.
pub fn settings(shell: &WeakEntity<AppShell>, id: u64, window: &Window, cx: &App) -> ViewSettings {
    let (theme, active, keyboard, reduced) = shell
        .upgrade()
        .map(|shell| {
            let shell = shell.read(cx);
            (
                shell.theme,
                shell.is_current(id),
                shell.keyboard_navigation,
                shell.reduced_motion,
            )
        })
        .unwrap_or_default();
    ViewSettings {
        width: f32::from(window.viewport_size().width),
        height: f32::from(window.viewport_size().height),
        theme,
        active,
        keyboard,
        reduced,
    }
}
