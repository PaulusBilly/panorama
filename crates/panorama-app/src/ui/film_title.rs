//! Film titles, the credits under them on cards, the hover ticket's field labels, page headers with
//! their tabs, and the names a person's page browses by are the only text Panorama sets in capitals.
//! GPUI has no text-transform, so the case is applied here; every other string keeps its natural
//! case.
use gpui::SharedString;

/// A film or show title as it is shown: "Perfect days" -> "PERFECT DAYS".
pub fn film_title(name: &str) -> SharedString {
    name.to_uppercase().into()
}

/// A card's director, country or year as it is shown: "Wim Wenders" -> "WIM WENDERS".
pub fn film_credit(text: &str) -> SharedString {
    text.to_uppercase().into()
}

/// A field label on the hover ticket as it is shown: "Runtime" -> "RUNTIME".
pub fn ticket_label(text: &str) -> SharedString {
    text.to_uppercase().into()
}

/// A page's title and the tabs under it, and a person's name and roles where they head a page or a portrait:
/// "Wim Wenders" -> "WIM WENDERS".
pub fn browse_title(text: &str) -> SharedString {
    text.to_uppercase().into()
}
