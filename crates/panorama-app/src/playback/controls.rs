//! Device-local player controls, independent of the current movie and party.
use serde::{Deserialize, Serialize};

pub const KEY: &str = "playerControls";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Controls {
    pub seek_seconds: u32,
    pub shift_seek_seconds: u32,
    pub popup_seconds: u32,
    pub show_clock: bool,
    pub loading_stats: bool,
    pub autoplay: bool,
    pub escape_fullscreen: bool,
    pub pause_minimized: bool,
    /// Offers to skip intros, recaps and credits.
    pub skip_button: bool,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            seek_seconds: 10,
            shift_seek_seconds: 3,
            popup_seconds: 35,
            show_clock: false,
            loading_stats: true,
            autoplay: true,
            escape_fullscreen: true,
            pause_minimized: false,
            skip_button: true,
        }
    }
}

impl Controls {
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let mut value: Self = serde_json::from_slice(bytes).unwrap_or_default();
        let defaults = Self::default();
        for (seconds, fallback) in [
            (&mut value.seek_seconds, defaults.seek_seconds),
            (&mut value.shift_seek_seconds, defaults.shift_seek_seconds),
            (&mut value.popup_seconds, defaults.popup_seconds),
        ] {
            if !(1..=300).contains(seconds) {
                *seconds = fallback;
            }
        }
        value
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("player controls contain only booleans and integers")
    }

    pub fn seek_step(self, shift: bool) -> f64 {
        f64::from(if shift {
            self.shift_seek_seconds
        } else {
            self.seek_seconds
        })
    }

    pub fn pause_on_minimize(self, in_party: bool, paused: bool) -> bool {
        self.pause_minimized && !in_party && !paused
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_intervals_do_not_reset_other_choices() {
        let prefs = Controls::from_bytes(
            br#"{"seek_seconds":0,"popup_seconds":301,"shift_seek_seconds":1,"show_clock":true}"#,
        );
        assert_eq!(prefs.seek_step(false), 10.);
        assert_eq!(prefs.seek_step(true), 1.);
        assert_eq!(prefs.popup_seconds, Controls::default().popup_seconds);
        assert!(prefs.show_clock);
        assert!(prefs.skip_button, "on for choices saved before it was one");
        assert_eq!(Controls::from_bytes(b"invalid"), Controls::default());
    }

    #[test]
    fn minimizing_never_pauses_the_party_or_toggles_a_paused_movie() {
        let mut prefs = Controls::default();
        assert!(!prefs.pause_on_minimize(false, false));
        prefs.pause_minimized = true;
        assert!(prefs.pause_on_minimize(false, false));
        assert!(!prefs.pause_on_minimize(true, false));
        assert!(!prefs.pause_on_minimize(false, true));
    }
}
