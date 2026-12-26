//! Where a grid's cards go when they are split under headings, as a person's films are by role.
use crate::{
    film_grid::former_ids,
    home_layout::Grid,
    theme::{space, typography::HEADING},
};
use panorama_core::addons::FilmDetails;
use std::ops::Range;

/// A heading and how many of the grid's films, in order, are under it.
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub title: String,
    pub films: usize,
}

/// A heading's line and the space under it.
pub const HEAD: f32 = HEADING.size * HEADING.line_height + space::px(space::XL);
/// Between one section's last row and the next heading.
const BETWEEN: f32 = space::px(space::X4L);

/// Rows and headings by their top, relative to the grid's.
pub struct Layout {
    pub heads: Vec<f32>,
    /// Each row's top and the cards in it.
    pub rows: Vec<(f32, Range<usize>)>,
    pub height: f32,
}

impl Layout {
    /// `count` cards under `sections`, or in one run when there are none.
    pub fn new(sections: &[Section], count: usize, grid: Grid) -> Self {
        let mut layout = Self {
            heads: vec![],
            rows: vec![],
            height: 0.0,
        };
        if sections.is_empty() {
            layout.run(0..count, grid);
        }
        let mut start = 0;
        for section in sections {
            if start > 0 {
                layout.height += BETWEEN;
            }
            layout.heads.push(layout.height);
            layout.height += HEAD;
            layout.run(start..start + section.films, grid);
            start += section.films;
        }
        layout
    }

    fn run(&mut self, cards: Range<usize>, grid: Grid) {
        let top = self.height;
        for (row, start) in cards.clone().step_by(grid.columns).enumerate() {
            let y = top + row as f32 * grid.stride();
            let end = (start + grid.columns).min(cards.end);
            self.rows.push((y, start..end));
            self.height = y + grid.height();
        }
    }

    /// Card `index`'s column and its row's top.
    pub fn place(&self, index: usize) -> (usize, f32) {
        let row = self.rows.partition_point(|(_, cards)| cards.end <= index);
        self.rows
            .get(row)
            .map_or((0, 0.0), |(top, cards)| (index - cards.start, *top))
    }

    /// The first card of the row at `y`, or of the one before it.
    pub fn at(&self, y: f32) -> usize {
        let after = self.rows.partition_point(|(top, _)| *top <= y);
        self.rows
            .get(after.saturating_sub(1))
            .map_or(0, |(_, cards)| cards.start)
    }
}

/// What tells each card from the others: a film can be under several headings.
pub fn keys<'a>(
    sections: &'a [Section],
    films: impl Iterator<Item = &'a str>,
) -> impl Iterator<Item = (&'a str, &'a str)> {
    sections
        .iter()
        .flat_map(|section| std::iter::repeat_n(section.title.as_str(), section.films))
        .chain(std::iter::repeat(""))
        .zip(films)
}

/// How far down the card at `anchor` moves when `new` replaces `old`.
pub fn moved(
    old: (&[FilmDetails], &[Section]),
    new: (&[FilmDetails], &[Section]),
    anchor: usize,
    grid: Grid,
) -> Option<f32> {
    let key = keys(old.1, old.0.iter().map(|film| film.id.as_str())).nth(anchor)?;
    let now = keys(new.1, former_ids(old.0, new.0)).position(|other| other == key)?;
    let top = |(films, sections): (&[FilmDetails], &[Section]), index| {
        Layout::new(sections, films.len(), grid).place(index).1
    };
    Some(top(new, now) - top(old, anchor))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: Grid = Grid {
        columns: 3,
        width: 320.0,
        gap: 4.0,
    };

    fn section(title: &str, films: usize) -> Section {
        Section {
            title: title.into(),
            films,
        }
    }

    #[test]
    fn every_heading_starts_a_row_of_its_own() {
        let layout = Layout::new(&[section("Actor", 4), section("Director", 2)], 6, GRID);
        let cards: Vec<_> = layout.rows.iter().map(|(_, cards)| cards.clone()).collect();
        assert_eq!(cards, [0..3, 3..4, 4..6]);
        assert_eq!(layout.heads.len(), 2);
        assert_eq!(layout.place(3), (0, HEAD + GRID.stride()));
        assert_eq!(layout.place(5).0, 1);
        let second = HEAD + GRID.stride() + GRID.height() + BETWEEN;
        assert!((layout.heads[1] - second).abs() < 0.01);
        assert_eq!(layout.place(4).1, layout.heads[1] + HEAD);
        assert_eq!((layout.at(0.0), layout.at(second + HEAD)), (0, 4));
    }

    #[test]
    fn without_headings_rows_run_on() {
        let layout = Layout::new(&[], 7, GRID);
        assert!(layout.heads.is_empty());
        assert_eq!(layout.place(6), (0, 2.0 * GRID.stride()));
        assert_eq!(layout.height, 2.0 * GRID.stride() + GRID.height());
        assert_eq!(Layout::new(&[], 0, GRID).height, 0.0);
    }

    #[test]
    fn a_film_listed_under_another_id_is_still_followed() {
        let film = |id: &str, name: &str| {
            let mut film = crate::fixtures::films().remove(0);
            (film.id, film.name) = (id.into(), name.into());
            film
        };
        let old = [film("a", "A"), film("tmdb:1", "One")];
        let new = [film("a", "A"), film("b", "B"), film("tt1", "One")];
        let grid = Grid { columns: 1, ..GRID };
        let shift = moved(
            (&old, &[section("Actor", 1), section("Director", 1)]),
            (&new, &[section("Actor", 2), section("Director", 1)]),
            1,
            grid,
        );
        assert_eq!(shift, Some(grid.stride()));
    }

    #[test]
    fn a_film_under_two_headings_is_two_cards() {
        let sections = [section("Actor", 1), section("Director", 1)];
        let keys: Vec<_> = keys(&sections, ["a", "a"].into_iter()).collect();
        assert_eq!(keys, [("Actor", "a"), ("Director", "a")]);
    }
}
