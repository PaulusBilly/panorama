//! A row of text tabs, as MUBI sets a show's seasons: festival editions, a show's seasons.
use crate::theme::space;
use crate::{
    home_layout::ViewSettings,
    theme::{
        DURATION_DELIBERATE, DURATION_STANDARD, EASE_EDITORIAL, RING_ROOM, focus_ring,
        typography::{CAPTION, HEADING},
    },
    transition::{Tween, bezier},
};
use gpui::{
    Animation, AnimationExt, Div, ElementId, FocusHandle, ScrollEvent, ScrollHandle, Stateful,
    Window, canvas, div, linear_color_stop, linear_gradient, point, prelude::*, px, svg,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Instant,
};

/// One tab: its label, the space under it, and its bar.
const ROW: f32 = 44.0;
/// The line a [`counted`] tab has under its label.
const COUNT: f32 = CAPTION.size * CAPTION.line_height + space::px(space::XXS);
/// The selected tab's bar, which sits on the strip's hairline.
const BAR: f32 = 3.0;
/// Where a row longer than the column fades into the page at a clipped end. All of it is the
/// button that pages the row that way.
const FADE: f32 = 88.0;
/// The share of the fade that is solid page, behind the chevron.
const SOLID: f32 = 0.45;
/// The row scrolls this far before the fade over that end is fully there.
const FADE_IN: f32 = 32.0;
/// How tall a [`counted_strip`] is, its rule aside.
pub const COUNTED: f32 = ROW + COUNT;
const CHEVRON: f32 = 20.0;
/// Names a fade's hover group, which lights its chevron.
const PAGER: &str = "tab-pager";
/// Under a label: the space down to its bar, then the bar.
const UNDER: f32 = space::px(space::MD) + BAR;
/// Where a label's line of text centres down a tab, so the chevrons sit level with it.
const LABEL_MIDDLE: f32 = ROW - UNDER - HEADING.size * HEADING.line_height / 2.0;

type Spans = Rc<RefCell<Vec<(f32, f32, String)>>>;

/// Where a strip's tabs sat last frame, so the bar can slide from the old tab to a new one.
#[derive(Default)]
pub struct Slide {
    /// Each label's left edge in the window, its width and its text, by tab.
    spans: Spans,
    /// The selected tab's place and label: a changed list can put another one in its place.
    shown: RefCell<Option<(usize, String)>>,
    /// The span the bar is sliding from, kept until the next pick.
    from: Cell<Option<(f32, f32)>>,
    /// The strip's sideways scroll, for a row longer than the column.
    scroll: ScrollHandle,
    /// A page the buttons asked for, gliding there as the carousels do.
    glide: Rc<Cell<Option<Tween>>>,
    /// A picked tab waiting to be brought into view once the row has laid out and overflows.
    reveal: Cell<bool>,
}

impl Slide {
    /// Where tab `index` sat last frame.
    fn span(&self, index: usize) -> Option<(f32, f32)> {
        self.spans.borrow().get(index).map(|&(x, w, _)| (x, w))
    }

    /// Tab `index`, labelled `label`, is selected this frame: where its bar slides from, if it
    /// just was picked.
    fn select(&self, index: usize, label: &str) -> Option<(f32, f32)> {
        let same = matches!(&*self.shown.borrow(), Some((i, had)) if *i == index && had == label);
        if !same {
            let previous = self.shown.replace(Some((index, label.to_owned())));
            self.from.set(previous.and_then(|(i, _)| self.span(i)));
            // Measurements of another list would reveal the wrong place, so wait for new ones.
            let stale = self.spans.borrow().get(index).is_some_and(|s| s.2 != label);
            if stale {
                self.spans.borrow_mut().clear();
            }
            // A picked tab, or the one a page opens on, is brought into view, and no paging
            // glide may carry it back out.
            self.reveal.set(true);
            self.glide.set(None);
        }
        self.from.get()
    }
}

/// Notes where item `index` sits, for the row to bring it into view and the bar to slide from.
fn span(slide: &Slide, index: usize, label: &str) -> impl IntoElement + use<> {
    let spans = slide.spans.clone();
    let label = label.to_owned();
    canvas(
        move |bounds, _, _| {
            let mut spans = spans.borrow_mut();
            if spans.len() <= index {
                spans.resize(index + 1, (0.0, 0.0, String::new()));
            }
            let (x, w) = (f32::from(bounds.origin.x), f32::from(bounds.size.width));
            spans[index] = (x, w, label.clone());
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

/// A tab, its label set in capitals like a section heading.
#[allow(clippy::too_many_arguments)]
pub fn tab(
    id: impl Into<ElementId>,
    index: usize,
    label: &str,
    selected: bool,
    slide: &Slide,
    focus: &FocusHandle,
    view: ViewSettings,
    window: &Window,
) -> Stateful<Div> {
    labelled(id, index, label, None, selected, slide, focus, view, window)
}

/// A [`tab`] with how many things are under it on a line below its label, as MUBI's search has.
/// The line stays empty until `count` is known. For a [`counted_strip`].
#[allow(clippy::too_many_arguments)]
pub fn counted(
    id: impl Into<ElementId>,
    index: usize,
    label: &str,
    count: Option<String>,
    selected: bool,
    slide: &Slide,
    focus: &FocusHandle,
    view: ViewSettings,
    window: &Window,
) -> Stateful<Div> {
    let count = Some(count.unwrap_or_default());
    labelled(
        id, index, label, count, selected, slide, focus, view, window,
    )
}

#[allow(clippy::too_many_arguments)]
fn labelled(
    id: impl Into<ElementId>,
    index: usize,
    label: &str,
    count: Option<String>,
    selected: bool,
    slide: &Slide,
    focus: &FocusHandle,
    view: ViewSettings,
    window: &Window,
) -> Stateful<Div> {
    let theme = view.theme;
    let spoken = match &count {
        Some(count) if !count.is_empty() => format!("{label}, {count}"),
        _ => label.to_owned(),
    };
    let bar = selected.then(|| {
        let bar = div()
            .absolute()
            .bottom_0()
            .left_0()
            .h(px(BAR))
            .w_full()
            .bg(theme.ink);
        let here = slide.span(index);
        match (slide.select(index, label), here) {
            // From the old tab's place and width to this one's, as one bar moving along.
            (Some((from_x, from_w)), Some((x, w))) if !view.reduced && w > 0.0 => bar
                .with_animation(
                    ("tab-bar", index),
                    Animation::new(DURATION_STANDARD).with_easing(|t| bezier(t, EASE_EDITORIAL)),
                    move |bar, t| {
                        let left = (from_x - x) * (1.0 - t);
                        bar.left(px(left)).w(px(from_w + (w - from_w) * t))
                    },
                )
                .into_any_element(),
            _ => bar.into_any_element(),
        }
    });
    focus_ring(
        div()
            .id(id)
            .role(gpui::Role::Tab)
            .aria_selected(selected)
            .aria_label(spoken)
            .cursor_pointer()
            .flex_none()
            .relative()
            .h(px(ROW + if count.is_some() { COUNT } else { 0.0 }))
            .flex()
            .flex_col()
            .justify_end()
            .text_color(if selected { theme.ink } else { theme.ink_muted })
            .hover(|style| style.text_color(theme.ink))
            .child(
                HEADING
                    .apply(div())
                    .relative()
                    .when(count.is_none(), |label| label.pb(px(UNDER)))
                    .child(label.to_string())
                    .child(span(slide, index, label)),
            )
            .children(count.map(|count| {
                CAPTION
                    .apply(div())
                    .h(px(COUNT + UNDER))
                    .pt(space::XXS)
                    .text_center()
                    .text_color(theme.ink_muted)
                    .child(count)
            }))
            .children(bar),
        focus,
        theme,
        view.active,
        view.keyboard,
        0.0,
        window,
    )
}

/// One filter in a [`pills`] row.
#[allow(clippy::too_many_arguments)]
pub fn pill(
    id: impl Into<ElementId>,
    index: usize,
    label: &str,
    selected: bool,
    slide: &Slide,
    focus: &FocusHandle,
    view: ViewSettings,
    window: &Window,
) -> Stateful<Div> {
    if selected {
        slide.select(index, label);
    }
    let element = div()
        .id(id)
        .role(gpui::Role::Tab)
        .aria_selected(selected)
        .aria_label(label.to_owned());
    focus_ring(
        crate::ui::pill::pill(element, label.to_owned(), selected).child(span(slide, index, label)),
        focus,
        view.theme,
        view.active,
        view.keyboard,
        crate::ui::pill::HEIGHT / 2.0,
        window,
    )
}

/// Filters in a row `width` wide that scrolls and pages as [`strip`] does, without its rule.
pub fn pills(
    id: &'static str,
    label: &'static str,
    width: f32,
    view: ViewSettings,
    slide: &Slide,
    window: &Window,
    pills: impl IntoIterator<Item = Stateful<Div>>,
) -> Div {
    let height = crate::ui::pill::HEIGHT + 2.0 * RING_ROOM;
    let shape = Shape {
        height,
        gap: space::SM,
        middle: height / 2.0,
    };
    // design-system: gives back the room the clipping row keeps for the focus ring
    scroller(id, label, width, shape, view, slide, window, pills).my(px(-RING_ROOM))
}

/// Where a scrolling row's items sit in it.
struct Shape {
    height: f32,
    gap: gpui::Rems,
    /// Where the chevrons centre down the row.
    middle: f32,
}

/// The tabs in a row across `width`, over a hairline the selected tab's bar rests on. A row
/// longer than the column scrolls sideways under a sideways gesture. It fades into the page at
/// each clipped end, as MUBI's does, and the fade pages it for a mouse with only a vertical
/// wheel. The page behind has to be `canvas` there.
#[allow(clippy::too_many_arguments)]
pub fn strip(
    id: &'static str,
    label: &'static str,
    width: f32,
    view: ViewSettings,
    slide: &Slide,
    window: &Window,
    tabs: impl IntoIterator<Item = Stateful<Div>>,
) -> Div {
    ruled(id, label, width, ROW, view, slide, window, tabs)
}

/// A [`strip`] of [`counted`] tabs.
pub fn counted_strip(
    id: &'static str,
    label: &'static str,
    width: f32,
    view: ViewSettings,
    slide: &Slide,
    window: &Window,
    tabs: impl IntoIterator<Item = Stateful<Div>>,
) -> Div {
    ruled(id, label, width, COUNTED, view, slide, window, tabs)
}

#[allow(clippy::too_many_arguments)]
fn ruled(
    id: &'static str,
    label: &'static str,
    width: f32,
    height: f32,
    view: ViewSettings,
    slide: &Slide,
    window: &Window,
    tabs: impl IntoIterator<Item = Stateful<Div>>,
) -> Div {
    let shape = Shape {
        height,
        gap: space::XXL,
        middle: LABEL_MIDDLE,
    };
    scroller(id, label, width, shape, view, slide, window, tabs)
        .border_b_1()
        .border_color(view.theme.rule)
}

#[allow(clippy::too_many_arguments)]
fn scroller(
    id: &'static str,
    label: &'static str,
    width: f32,
    shape: Shape,
    view: ViewSettings,
    slide: &Slide,
    window: &Window,
    tabs: impl IntoIterator<Item = Stateful<Div>>,
) -> Div {
    let theme = view.theme;
    let scroll = slide.scroll.clone();
    let glide = slide.glide.clone();
    // GPUI drops a reveal asked for before the row has laid out, so the strip places it itself
    // once it knows where the tabs sat, and only then lets the request go.
    if slide.reveal.get()
        && let Some(index) = slide.shown.borrow().as_ref().map(|(index, _)| *index)
    {
        if let Some(offset) = revealing(&slide.spans.borrow(), index, width, &scroll) {
            scroll.set_offset(point(px(offset), scroll.offset().y));
            slide.reveal.set(false);
            window.request_animation_frame();
        } else if slide.spans.borrow().is_empty() {
            // Nothing measured yet: look again once the row has laid out.
            window.request_animation_frame();
        }
    }
    if let Some(tween) = glide.get() {
        let now = Instant::now();
        scroll.set_offset(point(
            px(-tween.value(now, view.reduced)),
            scroll.offset().y,
        ));
        if tween.moving(now, view.reduced) {
            window.request_animation_frame();
        } else {
            glide.set(None);
        }
    }
    let max = f32::from(scroll.max_offset().x).max(0.0);
    let position = crate::carousel::clamped(scroll.offset().x, max);
    let held = glide.clone();
    let row = div()
        .id(id)
        .role(gpui::Role::TabList)
        .aria_label(label)
        .w(px(width))
        // A scroll container takes no height from its row; this is one tab.
        .h(px(shape.height))
        .overflow_x_scroll()
        .track_scroll(&scroll)
        .flex()
        .items_center()
        .gap(shape.gap)
        // Only sideways gestures move the row, so scrolling down over it moves the page.
        .restrict_scroll_to_axis()
        .on_scroll(move |_: &ScrollEvent, window, _| {
            // A swipe takes over from a glide under way.
            held.set(None);
            window.refresh();
        })
        .children(tabs)
        // The buttons follow the laid-out row, which can change without a render: after a
        // resize, or on the first frame, before the row knows its length.
        .child({
            let (scroll, shown) = (scroll.clone(), (position > 1.0, position < max - 1.0));
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let max = f32::from(scroll.max_offset().x).max(0.0);
                    let position = crate::carousel::clamped(scroll.offset().x, max);
                    if (position > 1.0, position < max - 1.0) != shown {
                        window.request_animation_frame();
                    }
                },
            )
            .absolute()
            .size_0()
        });
    let pager = |forward: bool, hidden: f32| {
        let (scroll, glide) = (scroll.clone(), glide.clone());
        // From clear to the page's own colour, toward the end it covers.
        let (angle, solid) = (if forward { 90.0 } else { 270.0 }, 1.0 - SOLID);
        div()
            .id((id, usize::from(forward)))
            .group(PAGER)
            .absolute()
            .top_0()
            .h(px(shape.height))
            .w(px(FADE))
            .map(|fade| {
                if forward {
                    fade.right_0().justify_end()
                } else {
                    fade.left_0()
                }
            })
            .opacity((hidden / FADE_IN).min(1.0))
            .bg(linear_gradient(
                angle,
                linear_color_stop(theme.canvas.opacity(0.0), 0.0),
                linear_color_stop(theme.canvas, solid),
            ))
            .occlude()
            .cursor_pointer()
            .flex()
            .role(gpui::Role::Button)
            .aria_label(if forward {
                "Later tabs"
            } else {
                "Earlier tabs"
            })
            .on_click(move |_, window, _| {
                let max = f32::from(scroll.max_offset().x).max(0.0);
                let from = crate::carousel::clamped(scroll.offset().x, max);
                let step = width * 0.7 * if forward { 1.0 } else { -1.0 };
                let now = Instant::now();
                let mut tween = Tween::fixed(from);
                tween.retarget(
                    (from + step).clamp(0.0, max),
                    DURATION_DELIBERATE,
                    Some(EASE_EDITORIAL),
                    now,
                );
                glide.set(Some(tween));
                window.refresh();
            })
            .child(
                svg()
                    .path(if forward {
                        "chevron-right.svg"
                    } else {
                        "chevron-left.svg"
                    })
                    .relative()
                    .top(px(shape.middle - CHEVRON / 2.0))
                    .size(px(CHEVRON))
                    .text_color(theme.ink_muted)
                    .group_hover(PAGER, |icon| icon.text_color(theme.ink)),
            )
    };
    // The fades lie over the row, inside the column, so its ends stay on the page's edges.
    div()
        .relative()
        .w(px(width))
        .child(row)
        .when(position > 1.0, |strip| strip.child(pager(false, position)))
        .when(position < max - 1.0, |strip| {
            strip.child(pager(true, max - position))
        })
}

/// The scroll offset that brings tab `index` wholly into a row `width` wide, from the labels'
/// window positions last frame; `None` until the row has laid out.
fn revealing(
    spans: &[(f32, f32, String)],
    index: usize,
    width: f32,
    scroll: &ScrollHandle,
) -> Option<f32> {
    let max = f32::from(scroll.max_offset().x);
    let (&(first, ..), &(x, w, _)) = (spans.first()?, spans.get(index)?);
    if max <= 0.0 || w <= 0.0 {
        return None;
    }
    // Where the tab starts along the row, whatever the row has scrolled to.
    let along = x - first;
    let shown = -f32::from(scroll.offset().x);
    Some(-reveal(along, w, shown, width).clamp(0.0, max))
}

/// How far a row `width` wide should have scrolled to show a tab starting `along` it and `w`
/// wide clear of the fades, moving as little as it can from `shown`.
fn reveal(along: f32, w: f32, shown: f32, width: f32) -> f32 {
    if along < shown + FADE {
        along - FADE
    } else if along + w > shown + width - FADE {
        along + w + FADE - width
    } else {
        shown
    }
}

#[cfg(test)]
mod tests {
    use super::Slide;

    #[test]
    fn a_reveal_moves_the_row_only_as_far_as_the_tab_needs() {
        use super::{FADE, reveal};
        assert_eq!(
            reveal(1900.0, 60.0, 0.0, 1100.0),
            860.0 + FADE,
            "off the right end, and clear of its fade"
        );
        assert_eq!(
            reveal(100.0, 60.0, 400.0, 1100.0),
            100.0 - FADE,
            "off the left end"
        );
        assert_eq!(reveal(500.0, 60.0, 400.0, 1100.0), 400.0, "already in view");
    }

    #[test]
    fn the_bar_slides_from_the_tab_picked_before() {
        let slide = Slide::default();
        assert_eq!(
            slide.select(0, "a"),
            None,
            "the first tab shown has nowhere to come from"
        );
        *slide.spans.borrow_mut() = measured(&[(100.0, 80.0, "a"), (216.0, 90.0, "b")]);
        assert_eq!(slide.select(0, "a"), None, "staying put does not slide");
        assert_eq!(slide.select(1, "b"), Some((100.0, 80.0)));
        assert_eq!(
            slide.select(1, "b"),
            Some((100.0, 80.0)),
            "the slide holds through its frames"
        );
        assert_eq!(slide.select(0, "a"), Some((216.0, 90.0)));
    }

    #[test]
    fn another_pill_at_the_same_place_is_revealed_once_measured() {
        let slide = Slide::default();
        slide.select(1, "Custom");
        *slide.spans.borrow_mut() = measured(&[(0.0, 40.0, "All"), (48.0, 90.0, "Custom")]);
        slide.reveal.set(false);
        slide.select(1, "Action");
        assert!(slide.reveal.get());
        assert!(slide.spans.borrow().is_empty(), "the old list's places");
    }

    fn measured(spans: &[(f32, f32, &str)]) -> Vec<(f32, f32, String)> {
        spans.iter().map(|&(x, w, l)| (x, w, l.into())).collect()
    }
}
