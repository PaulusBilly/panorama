use gpui::{Rems, Styled, px, rems};

/// Width of the navigation sidebar every route except the player reserves.
pub const SIDEBAR_WIDTH: f32 = 80.0;
/// The narrowest margin: the sidebar, which sits inside the left one, and room beside it.
const MARGIN_MIN: f32 = SIDEBAR_WIDTH + 12.0;
/// Every film card's width. As on MUBI, a wider window adds cards instead of stretching them, so
/// a title always has the same size against its card. Three fit the default 1280 window.
pub const CARD_WIDTH: f32 = 360.0;
/// The hairline between cards side by side.
const GAP: f32 = 6.0;

/// The content column every route aligns to: as many whole cards as fit, centred in the window
/// between equal margins, the sidebar sitting inside the left one.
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
        let room = (window_width - MARGIN_MIN * 2.0).max(0.0);
        let cards = ((room + GAP) / (CARD_WIDTH + GAP)).floor();
        // The app's smallest window holds two cards; only a narrower capture fills its room.
        let width = if cards >= 2.0 {
            cards * (CARD_WIDTH + GAP) - GAP
        } else {
            room
        };
        Self {
            left: ((window_width - width) / 2.0).floor().max(MARGIN_MIN),
            width,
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
    fn the_column_holds_whole_cards_between_margins_that_hold_the_sidebar() {
        for (window, left, width) in [
            (100.0, 92.0, 0.0),
            (800.0, 92.0, 616.0),
            (960.0, 117.0, 726.0),
            (1275.0, 274.0, 726.0),
            (1276.0, 92.0, 1092.0),
            (1280.0, 94.0, 1092.0),
            (1440.0, 174.0, 1092.0),
            (1920.0, 231.0, 1458.0),
            (2560.0, 185.0, 2190.0),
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
