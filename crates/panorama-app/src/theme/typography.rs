//! Tier 2 type roles, smallest first. Each text element takes one role, by what it is rather
//! than how big it should look. A size not listed here is a new role: add it here and to the type
//! table in crates/panorama-app/DESIGN.md, never as a local `TypeStyle`. The interface stays at
//! 500 or lighter except `CARD_DIRECTOR` (600 at 12 px, for contrast beside 400 country/year);
//! hierarchy comes from size and weight, then colour, never letter-spacing.
use crate::assets::Weighted;
use gpui::{FontWeight, Styled, px, relative};

/// Font size, weight and line height applied as one style.
#[derive(Clone, Copy, Debug)]
pub struct TypeStyle {
    /// Logical pixel size.
    pub size: f32,
    /// Numeric CSS weight.
    pub weight: f32,
    /// Unitless line height.
    pub line_height: f32,
}

/// Versions, counts, timestamps, secondary meta.
pub const CAPTION: TypeStyle = TypeStyle {
    size: 12.0,
    weight: 400.0,
    line_height: 1.4,
};
/// Descriptions, messages, row meta: ordinary content.
pub const BODY: TypeStyle = TypeStyle {
    size: 14.0,
    weight: 400.0,
    line_height: 1.5,
};
/// Row titles, control labels, tabs and button labels.
pub const LABEL: TypeStyle = TypeStyle {
    size: 14.0,
    weight: 500.0,
    line_height: 1.3,
};
/// Reading text: a synopsis, release notes, a message to read from across the room.
pub const PROSE: TypeStyle = TypeStyle {
    size: 16.0,
    weight: 400.0,
    line_height: 1.55,
};
/// Group titles inside a section, credited names.
pub const SUBHEADING: TypeStyle = TypeStyle {
    size: 16.0,
    weight: 500.0,
    line_height: 1.3,
};
/// Section headings, dialog and sheet titles.
pub const HEADING: TypeStyle = TypeStyle {
    size: 18.0,
    weight: 500.0,
    line_height: 1.3,
};
/// A card's director, country and year, under its title. Always in capitals, which is what lets
/// it sit below the 14 floor for text over artwork.
pub const CARD_CREDITS: TypeStyle = TypeStyle {
    size: 12.0,
    weight: 400.0,
    line_height: 1.15,
};
/// The director name inside `CARD_CREDITS`: semibold (600) directly beside 400 country and year,
/// so it scans cleanly at 12 px without getting chunky.
pub const CARD_DIRECTOR: TypeStyle = TypeStyle {
    size: 12.0,
    weight: 600.0,
    line_height: 1.15,
};
/// An eyebrow note over a card's title (e.g. `SERIES` or episode progress), always in capitals.
pub const CARD_NOTE: TypeStyle = TypeStyle {
    size: 12.0,
    weight: 500.0,
    line_height: 1.15,
};
/// The maker's name in a two-line format mark (`Dolby` over `VISION`), and the format under it, in
/// capitals. Only `ui::badge::format` uses them.
pub const MARK: TypeStyle = TypeStyle {
    size: 11.0,
    weight: 500.0,
    line_height: 1.2,
};
pub const MARK_FORMAT: TypeStyle = TypeStyle {
    size: 7.0,
    weight: 500.0,
    line_height: 1.0,
};
/// Film titles on cards. Tight 1.05 display leading at Medium (500), matching MUBI's tiles.
pub const CARD_TITLE: TypeStyle = TypeStyle {
    size: 22.0,
    weight: 500.0,
    line_height: 1.05,
};
/// The largest title inside a dialog, a panel or the player's bar.
pub const TITLE: TypeStyle = TypeStyle {
    size: 24.0,
    weight: 500.0,
    line_height: 1.2,
};
/// Film titles over artwork, a page's title and a person's name, nothing else, at its largest.
/// Its size follows the window: see [`display`].
pub const DISPLAY: TypeStyle = TypeStyle {
    size: 44.0,
    weight: 500.0,
    line_height: 1.0,
};

/// The display role for a window `width` wide: 3.2% of it, from 32 to 44, so a title shrinks on
/// narrow windows instead of crowding the column.
pub fn display(width: f32) -> TypeStyle {
    TypeStyle {
        size: (width * 0.032).clamp(32.0, DISPLAY.size),
        ..DISPLAY
    }
}

impl TypeStyle {
    /// Apply all type properties together.
    pub fn apply<T: Styled>(self, element: T) -> T {
        element
            .text_size(px(self.size))
            .weight(FontWeight(self.weight))
            .line_height(relative(self.line_height))
    }
}

/// The type roles as style methods: `div().label().child("Sources")`.
pub trait Typography: Styled + Sized {
    /// Versions, counts, timestamps, secondary meta.
    fn caption(self) -> Self {
        CAPTION.apply(self)
    }
    /// Ordinary content.
    fn body(self) -> Self {
        BODY.apply(self)
    }
    /// Row titles, control labels, tabs and button labels.
    fn label(self) -> Self {
        LABEL.apply(self)
    }
    /// Reading text.
    fn prose(self) -> Self {
        PROSE.apply(self)
    }
    /// Group titles inside a section, credited names.
    fn subheading(self) -> Self {
        SUBHEADING.apply(self)
    }
    /// Section headings, dialog and sheet titles.
    fn heading(self) -> Self {
        HEADING.apply(self)
    }
    /// A card's director, country and year.
    fn card_credits(self) -> Self {
        CARD_CREDITS.apply(self)
    }
    /// The director name inside a card's credit line (semibold beside 400 country and year).
    fn card_director(self) -> Self {
        CARD_DIRECTOR.apply(self)
    }
    /// An eyebrow note over a card's title.
    fn card_note(self) -> Self {
        CARD_NOTE.apply(self)
    }
    /// Film titles on cards.
    fn card_title(self) -> Self {
        CARD_TITLE.apply(self)
    }
    /// Page titles.
    fn title(self) -> Self {
        TITLE.apply(self)
    }
    /// Film titles over artwork, sized for the window: see [`display`].
    fn display(self, width: f32) -> Self {
        display(width).apply(self)
    }
}
impl<T: Styled> Typography for T {}

#[cfg(test)]
mod tests {
    /// The interface stops at semibold (600). Subtitles take their weight from a user preference
    /// at runtime, so they never name a heavy weight in source.
    #[test]
    fn interface_never_uses_bold() {
        let src = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));
        let found = heavy_weights(src);
        assert!(found.is_empty(), "weights above semibold: {found:?}");
    }

    fn heavy_weights(dir: &std::path::Path) -> Vec<String> {
        // Assembled at runtime so this file does not match itself.
        let banned: Vec<String> = ["BOLD", "EXTRA_BOLD", "BLACK"]
            .iter()
            .map(|name| format!("FontWeight::{name}"))
            .chain(
                ["700", "800", "900"]
                    .iter()
                    .map(|w| format!("weight: {w}.0")),
            )
            .collect();
        let mut found = vec![];
        for path in std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()) {
            if path.is_dir() {
                found.extend(heavy_weights(&path));
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap_or_default();
            for (number, line) in source.lines().enumerate() {
                if banned.iter().any(|b| line.contains(b.as_str())) {
                    found.push(format!("{}:{}", path.display(), number + 1));
                }
            }
        }
        found
    }
}
