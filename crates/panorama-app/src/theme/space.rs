//! The spacing scale. Pick a step by the relationship between two things, not by eye: see
//! "Spacing" in crates/panorama-app/DESIGN.md. In `rem`, so a later interface zoom scales the layout too.
use gpui::{Rems, rems};

/// 2px: optical correction, such as an icon baseline nudge.
pub const XXS: Rems = rems(0.125);
/// 4px: parts of one control, such as a title and its description.
pub const XS: Rems = rems(0.25);
/// 8px: closely related controls, such as a button's icon and label, or dialog actions.
pub const SM: Rems = rems(0.5);
/// 12px: one content group; a row's vertical padding.
pub const MD: Rems = rems(0.75);
/// 16px: separate groups in a section; a row's horizontal padding, panel and sheet padding.
pub const LG: Rems = rems(1.0);
/// 24px: separate sections.
pub const XL: Rems = rems(1.5);
/// 32px: major region boundaries, such as a page title and its content.
pub const XXL: Rems = rems(2.0);
/// 48px: page bands, such as the hero and the first row.
pub const X3L: Rems = rems(3.0);
/// 64px: page edges at large sizes.
pub const X4L: Rems = rems(4.0);

/// A step in logical pixels, for layout arithmetic that has to agree with the elements it
/// places. 1rem is the gpui-component theme's 16px font size (theme/component.rs).
pub const fn px(step: Rems) -> f32 {
    step.0 * 16.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scale_only_grows() {
        let steps = [XXS, XS, SM, MD, LG, XL, XXL, X3L, X4L];
        assert!(steps.windows(2).all(|pair| pair[0].0 < pair[1].0));
        // 1rem is the gpui-component theme's 16px font size (theme/component.rs).
        assert_eq!(LG.0 * 16.0, 16.0);
    }
}
