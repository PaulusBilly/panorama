//! What a screen reader gets beyond a control's role and name.
//!
//! GPUI never exposes plain text children, so anything only drawn is silent. [`Spoken`] gives an
//! element the text it shows. A live region needs that text as its *value*: macOS announces
//! values only, and Windows takes the name of a [`Role::Label`] from its value.
use gpui::{
    AnyElement, App, Bounds, ContentMask, Div, Element, ElementId, GlobalElementId,
    InspectorElementId, LayoutId, Pixels, Role, SharedString, Stateful, Window,
    accesskit::{Live, Toggled},
    div,
    prelude::*,
    px,
};

pub trait Spoken: Sized {
    /// Read as this text when the reader gets to it.
    fn spoken(self, text: impl Into<SharedString>) -> Self;
    /// Read out when it appears or changes, once the reader is done with what it was saying.
    /// Empty text says nothing.
    fn announced(self, text: impl Into<SharedString>) -> Self;
    /// Read out at once: something failed.
    fn alerted(self, text: impl Into<SharedString>) -> Self;
    /// A heading, 1 for the page's title.
    fn titled(self, text: impl Into<SharedString>, level: usize) -> Self;
    /// One of several choices, of which one is taken.
    fn choice(self, chosen: bool) -> Self;
    /// A control that can't be used right now.
    fn unavailable(self, unavailable: bool) -> Self;
    /// A dialog that keeps the reader away from what is behind it.
    fn modal(self) -> Self;
    /// Out of the reader's way, with everything in it, while a dialog covers it.
    fn covered(self, covered: bool) -> Self;
}

impl Spoken for Stateful<Div> {
    fn spoken(self, text: impl Into<SharedString>) -> Self {
        self.role(Role::Label).aria_value(text)
    }

    fn announced(self, text: impl Into<SharedString>) -> Self {
        live(self, text.into(), Live::Polite)
    }

    fn alerted(self, text: impl Into<SharedString>) -> Self {
        live(self, text.into(), Live::Assertive)
    }

    fn titled(self, text: impl Into<SharedString>, level: usize) -> Self {
        self.role(Role::Heading).aria_label(text).aria_level(level)
    }

    fn choice(self, chosen: bool) -> Self {
        self.role(Role::RadioButton).aria_toggled(toggled(chosen))
    }

    fn unavailable(self, unavailable: bool) -> Self {
        self.when(unavailable, |element| {
            element.a11y_synthetic_children(|tree| tree.parent_node().set_disabled())
        })
    }

    fn modal(self) -> Self {
        self.a11y_synthetic_children(|tree| tree.parent_node().set_modal())
    }

    fn covered(self, covered: bool) -> Self {
        self.when(covered, |element| {
            element.a11y_synthetic_children(|tree| tree.parent_node().set_hidden())
        })
    }
}

fn live(element: Stateful<Div>, text: SharedString, live: Live) -> Stateful<Div> {
    element
        .role(Role::Label)
        .when(!text.is_empty(), |element| element.aria_value(text))
        .a11y_synthetic_children(move |tree| tree.parent_node().set_live(live))
}

pub fn toggled(on: bool) -> Toggled {
    if on { Toggled::True } else { Toggled::False }
}

/// Text that is drawn and read alike. Its words are its id, so a list that can repeat them gives
/// each row one of its own.
pub fn said(text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    div().id(text.clone()).spoken(text.clone()).child(text)
}

/// Announce `copy` without adding visible layout space.
pub fn status(id: &'static str, copy: String) -> Stateful<Div> {
    div().id(id).announced(copy).absolute().size(px(0.0))
}

/// Keep `child` within reach of the keyboard and a screen reader while nothing of it shows and
/// the mouse passes through it.
pub fn unseen(child: impl IntoElement) -> Unseen {
    Unseen(child.into_any_element())
}

pub struct Unseen(AnyElement);

impl Unseen {
    /// Clipped to nothing: no pixels, and no place for the mouse to be over.
    fn clip<R>(window: &mut Window, draw: impl FnOnce(&mut Window) -> R) -> R {
        let nothing = ContentMask {
            bounds: Bounds::default(),
        };
        window.with_content_mask(Some(nothing), draw)
    }
}

impl Element for Unseen {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.0.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        Self::clip(window, |window| self.0.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        Self::clip(window, |window| self.0.paint(window, cx));
    }
}
