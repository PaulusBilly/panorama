//! Panorama's application shell, theme and navigation.
pub mod a11y;
pub mod account_menu;
pub mod addons_screen;
pub mod alert_row;
pub mod app;
pub mod app_state;
pub mod args;
pub mod assets;
#[allow(unsafe_code)]
pub mod awake;
pub mod award_marks;
pub mod button;
pub mod carousel;
pub mod cascade_loader;
pub mod catalog_switcher;
pub mod continue_row;
pub mod continue_watching;
pub mod debug;
mod device;
pub mod film_card;
pub mod film_display;
pub mod film_grid;
pub mod fixtures;
pub mod hero;
pub mod home_layout;
pub mod image_cache;
pub mod join_party;
#[allow(unsafe_code)]
pub mod link_handler;
pub mod login;
pub mod party;
pub mod party_lobby;
pub mod party_prompt;
pub mod playback;
pub mod prefetch;
pub mod router;
pub mod routes;
pub mod series_directors;
pub mod services;
mod settings_metrics;
mod settings_prefs;
pub mod sidebar;
pub mod source_lookup;
pub mod tab_strip;
pub mod theme;
pub mod ticket;
pub mod tint;
pub mod titlebar;
pub mod trailer_preview;
pub mod transition;
pub mod updater;
#[allow(unsafe_code)]
pub mod window_controls;
pub mod zoom;

pub mod startup_error;
