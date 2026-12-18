use gpui::{Rems, Styled, px, rems};

/// Width of the navigation sidebar every route except the player reserves.
pub const SIDEBAR_WIDTH: f32 = 80.0;
/// Each margin's share of the window, as on MUBI: the page is one centred column.
const MARGIN_SHARE: f32 = 0.115;
/// The narrowest margin: the sidebar, which sits inside the left one, and room beside it.
const MARGIN_MIN: f32 = SIDEBAR_WIDTH + 24.0;
/// The hairline between cards side by side.
const GAP: f32 = 6.0;

/// The content column every route aligns to: centred in the window between equal margins, the
/// sidebar sitting inside the left one, so the page is balanced against the window's edges.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Column {
    pub left: f32,
    /// Usable width.
    pub width: f32,
    /// Space between cards side by side.
    pub gap: f32,
}

impl Column {
    /// Place the column for a window width.
    pub fn at(window_width: f32) -> Self {
        let margin = (window_width * MARGIN_SHARE).round().max(MARGIN_MIN);
        Self {
            left: margin,
            width: (window_width - margin * 2.0).max(0.0),
            gap: GAP,
        }
    }
}

/// Where a scrolling page's content starts below the window's top edge.
pub const PAGE_TOP: Rems = rems(3.5);
/// Room below a scrolling page's last row, so it never ends hard against the window edge.
pub const PAGE_END: Rems = rems(7.0);

/// Placement on the page's column: the layout counterpart of `space`, for values the window
/// width decides rather than a step of the scale.
pub trait Place: Styled + Sized {
    /// Starts at the column's left edge and takes its width.
    fn in_column(self, col: Column) -> Self {
        self.ml(px(col.left)).w(px(col.width))
    }

    /// Starts at the column's left edge, as wide as its content.
    fn at_column(self, col: Column) -> Self {
        self.ml(px(col.left))
    }

    /// Cards side by side, the column's hairline apart.
    fn card_gap(self) -> Self {
        self.gap(px(GAP))
    }

    /// Clears the title bar's controls, for a layer that covers the whole window.
    fn below_titlebar(self) -> Self {
        self.pt(px(crate::titlebar::SAFE_TOP))
    }

    /// Room for the outer focus ring inside a clipping scroll area, given back outside it so
    /// the layout doesn't move.
    fn ring_room(self) -> Self {
        self.py(px(super::RING_ROOM)).my(px(-super::RING_ROOM))
    }

    /// A scrolling page's top and bottom room.
    fn page_ends(self) -> Self {
        self.pt(PAGE_TOP).pb(PAGE_END)
    }
}

impl<E: Styled> Place for E {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_column_is_centred_with_margins_that_hold_the_sidebar() {
        for (window, left, width) in [
            (100.0, 104.0, 0.0),
            (800.0, 104.0, 592.0),
            (1280.0, 147.0, 986.0),
            (1440.0, 166.0, 1108.0),
            (1920.0, 221.0, 1478.0),
        ] {
            let col = Column::at(window);
            assert_eq!(
                (col.left, col.width, col.gap),
                (left, width, 6.0),
                "{window}"
            );
        }
    }
}
