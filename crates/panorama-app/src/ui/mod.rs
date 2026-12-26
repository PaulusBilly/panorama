//! Tier 3: components. Each owns its geometry and component tokens, so a screen says what it
//! wants (`progress::card_edge(0.4)`) and never how it looks. Components may read
//! `theme::palette`; screens may not. See crates/panorama-app/DESIGN.md.
pub mod arrow;
pub mod badge;
pub mod choice_row;
pub mod empty_state;
pub mod field;
pub mod film_title;
pub mod link;
pub mod menu;
pub mod page_header;
pub mod pill;
pub mod portrait;
pub mod progress;
pub mod rating;
pub mod section_header;
pub mod segmented;
pub mod setting_row;
pub mod status;
pub mod switch;

pub use film_title::{browse_title, film_credit, film_title, ticket_label};
pub use link::text_link;
pub use page_header::{page_header, page_header_tabs};
pub use setting_row::SettingRow;
pub use switch::switch;
