//! Film titles are the one place Panorama sets text in capitals. GPUI has no text-transform,
//! so the case is applied here, to the title only; every other string keeps its natural case.
use gpui::SharedString;

/// A film or show title as it is shown: "Perfect days" -> "PERFECT DAYS".
pub fn film_title(name: &str) -> SharedString {
    name.to_uppercase().into()
}
