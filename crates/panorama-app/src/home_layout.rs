use crate::theme::CARD_WIDTH;

/// Height of a tile as a share of its width: 16:9.
pub const TILE_RATIO: f32 = 9.0 / 16.0;

/// Narrowest tile two to a row, for a capture smaller than the app's smallest window.
const NARROW_TILE: f32 = 280.0;

#[derive(Clone, Copy, Debug)]
pub struct Grid {
    /// Columns in each virtualized row.
    pub columns: usize,
    /// Fixed tile width in logical pixels.
    pub width: f32,
    /// Space between tiles, the column's.
    pub gap: f32,
}
impl Grid {
    /// As many whole cards as the column holds; it is sized to end on one. A column too narrow
    /// for two full cards splits its width instead.
    pub fn fit(col: crate::theme::Column) -> Self {
        let (width, gap) = (col.width.max(0.0), col.gap);
        let columns = ((width + gap) / (CARD_WIDTH + gap)).floor() as usize;
        if columns >= 2 {
            return Self {
                columns,
                width: CARD_WIDTH,
                gap,
            };
        }
        let columns = if width >= NARROW_TILE * 2.0 + gap {
            2
        } else {
            1
        };
        Self {
            columns,
            width: ((width - gap * (columns - 1) as f32) / columns as f32).floor(),
            gap,
        }
    }
    pub fn height(self) -> f32 {
        (self.width * TILE_RATIO).round()
    }
    pub fn total_width(self) -> f32 {
        self.width * self.columns as f32 + self.gap * self.columns.saturating_sub(1) as f32
    }
    /// Space between rows, an eighth of a tile as on MUBI, so larger cards breathe more.
    pub fn row_gap(self) -> f32 {
        (self.width * 0.125).round()
    }
    /// Fixed virtualization stride including the row gap.
    pub fn stride(self) -> f32 {
        self.height() + self.row_gap()
    }
    /// Distance from one tile's left edge to the next.
    pub fn pitch(self) -> f32 {
        self.width + self.gap
    }
}

/// The page footer, empty for now. Its height is the room a card preview on the last row
/// needs to open fully, since the preview hangs below its tile and the page clips there.
pub fn footer() -> gpui::Div {
    use gpui::{Styled, div, px};
    div().w_full().h(px(240.0)).flex_shrink_0()
}

/// Shared logical viewport and interaction settings for Home elements.
#[derive(Clone, Copy)]
pub struct ViewSettings {
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) theme: crate::theme::Theme,
    pub(crate) active: bool,
    pub(crate) keyboard: bool,
    pub(crate) reduced: bool,
}
impl ViewSettings {
    /// The content column for this viewport; derived, never stored.
    pub fn column(&self) -> crate::theme::Column {
        crate::theme::Column::at(self.width)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_wider_window_adds_cards_and_never_stretches_them() {
        for (window, columns) in [
            (960.0, 2),
            (1280.0, 3),
            (1440.0, 3),
            (1728.0, 4),
            (1920.0, 4),
            (2560.0, 6),
            (3840.0, 10),
        ] {
            let col = crate::theme::Column::at(window);
            let grid = Grid::fit(col);
            assert_eq!(
                (grid.columns, grid.width),
                (columns, CARD_WIDTH),
                "{window}"
            );
            assert_eq!(grid.total_width(), col.width, "{window}");
        }
    }
    #[test]
    fn a_column_too_narrow_for_two_cards_is_split() {
        for (width, columns, tile) in [(280.0, 1, 280.0), (565.0, 1, 565.0), (566.0, 2, 280.0)] {
            let grid = Grid::fit(crate::theme::Column {
                left: 0.0,
                width,
                gap: 6.0,
            });
            assert_eq!((grid.columns, grid.width), (columns, tile), "{width}");
        }
    }
    #[test]
    fn tiles_are_sixteen_by_nine() {
        assert_eq!(
            Grid {
                columns: 3,
                width: 480.0,
                gap: 24.0
            }
            .height(),
            270.0
        );
    }
}
