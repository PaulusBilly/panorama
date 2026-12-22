use super::Theme;
use gpui::{
    Bounds, Div, FocusHandle, IntoElement, Pixels, ScrollHandle, Stateful, WeakFocusHandle, Window,
    canvas, div, point, prelude::*, px,
};
use std::cell::{Cell, RefCell};

/// Room a clipping scroll area leaves around its items, so the outer ring stays visible.
pub const RING_ROOM: f32 = 4.0;

/// How far the outer ring is drawn outside its control.
const RING_OUTSET: f32 = 2.0;

/// Apply the inset outline and outer keyboard focus ring to a control.
///
/// The outline follows the control's own corner radius: 0 for cards and rows, h/2 for pills.
pub fn focus_ring(
    element: Stateful<Div>,
    focus: &FocusHandle,
    theme: Theme,
    active: bool,
    keyboard_navigation: bool,
    radius: f32,
    window: &Window,
) -> Stateful<Div> {
    let focused = focus.is_focused(window);
    if !focused {
        forget(focus);
    }
    let visible = active && keyboard_navigation && focused;
    element
        .relative()
        .track_focus(&focus.clone().tab_stop(active))
        .when(visible, |element| {
            let ringed = focus.downgrade();
            element
                .child(
                    canvas(
                        move |bounds, _, _| announce(ringed, bounds),
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(
                    div()
                        .absolute()
                        .inset(px(-RING_OUTSET))
                        .rounded(px(radius + RING_OUTSET))
                        .border_2()
                        .border_color(theme.focus_outer),
                )
                .child(
                    div()
                        .absolute()
                        .inset(px(2.0))
                        .rounded(px((radius - 2.0).max(0.0)))
                        .border_2()
                        .border_color(theme.focus_inner),
                )
        })
}

/// The band at the top of the window that the window buttons cover.
const COVERED_TOP: f32 = 32.0;
/// Space left between a control scrolled into view and the edge it came from.
const REVEAL_MARGIN: f32 = 48.0;

thread_local! {
    /// The control that last drew its ring, so a ring announces itself once and a wheel scroll
    /// away from it is left alone.
    static RINGED: RefCell<Option<WeakFocusHandle>> = const { RefCell::new(None) };
    /// Where a ring that has just appeared was laid out, until its page takes it.
    static APPEARED: Cell<Option<Bounds<Pixels>>> = const { Cell::new(None) };
}

fn announce(focus: WeakFocusHandle, bounds: Bounds<Pixels>) {
    RINGED.with_borrow_mut(|ringed| {
        if ringed.as_ref() != Some(&focus) {
            *ringed = Some(focus);
            APPEARED.set(Some(bounds));
        }
    });
}

fn forget(focus: &FocusHandle) {
    RINGED.with_borrow_mut(|ringed| {
        if ringed.as_ref().is_some_and(|ringed| ringed == focus) {
            *ringed = None;
        }
    });
}

/// Wrap a scrolling page's content so a control that takes the keyboard focus ring scrolls into
/// view. `scroll` must be the handle the surrounding scroll area tracks.
pub fn keep_focus_in_view(scroll: &ScrollHandle, content: impl IntoElement) -> Div {
    let scroll = scroll.clone();
    div()
        .relative()
        .w_full()
        // Children lay out in order: drop a ring from outside this page, then take one from it.
        .child(
            canvas(|_, _, _| APPEARED.set(None), |_, _, _, _| {})
                .absolute()
                .size_0(),
        )
        .child(content)
        .child(
            canvas(
                move |_, window, _| {
                    let Some(ring) = APPEARED.take() else {
                        return;
                    };
                    let view = scroll.bounds();
                    let by = scroll_by(
                        (f32::from(ring.top()), f32::from(ring.bottom())),
                        (f32::from(view.top()), f32::from(view.bottom())),
                    );
                    let offset = scroll.offset();
                    let lowest = -f32::from(scroll.max_offset().y);
                    let y = (f32::from(offset.y) + by).clamp(lowest.min(0.0), 0.0);
                    if y != f32::from(offset.y) {
                        scroll.set_offset(point(offset.x, px(y)));
                        // A refresh is ignored while drawing.
                        window.on_next_frame(|window, _| window.refresh());
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_0(),
        )
}

/// How far to move the content so the control at `ring` (top, bottom) shows inside `view` with
/// its outer ring; 0 when it already does. Both are in window coordinates. A control taller than
/// the view shows its top.
fn scroll_by(ring: (f32, f32), view: (f32, f32)) -> f32 {
    let top = view.0.max(COVERED_TOP);
    let to_top = top + REVEAL_MARGIN - ring.0;
    if ring.0 - RING_OUTSET < top {
        to_top
    } else if ring.1 + RING_OUTSET > view.1 {
        (view.1 - REVEAL_MARGIN - ring.1).max(to_top)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: (f32, f32) = (0.0, 1000.0);

    #[test]
    fn a_visible_control_does_not_move_the_page() {
        assert_eq!(scroll_by((34.0, 74.0), VIEW), 0.0);
        assert_eq!(scroll_by((958.0, 998.0), VIEW), 0.0);
    }

    #[test]
    fn a_control_whose_outer_ring_is_clipped_moves_the_page() {
        assert!(scroll_by((33.0, 73.0), VIEW) > 0.0);
        assert!(scroll_by((959.0, 999.0), VIEW) < 0.0);
        assert!(scroll_by((960.0, 1000.0), VIEW) < 0.0);
    }

    #[test]
    fn a_view_below_the_window_buttons_uses_its_whole_height() {
        let view = (300.0, 1000.0);
        assert_eq!(scroll_by((310.0, 350.0), view), 0.0);
        assert_eq!(
            290.0 + scroll_by((290.0, 330.0), view),
            300.0 + REVEAL_MARGIN
        );
    }

    #[test]
    fn a_hidden_control_lands_inside_the_view_clear_of_its_edge() {
        for ring in [
            (1200.0, 1240.0),
            (980.0, 1020.0),
            (-300.0, -260.0),
            (10.0, 50.0),
        ] {
            let by = scroll_by(ring, VIEW);
            assert!(ring.0 + by >= COVERED_TOP + REVEAL_MARGIN, "{ring:?}");
            assert!(ring.1 + by <= VIEW.1 - REVEAL_MARGIN, "{ring:?}");
        }
    }

    #[test]
    fn a_control_taller_than_the_view_shows_its_top() {
        let by = scroll_by((1100.0, 2600.0), VIEW);
        assert_eq!(1100.0 + by, COVERED_TOP + REVEAL_MARGIN);
    }
}
