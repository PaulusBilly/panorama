//! Debrid services a watch-party guest can use with their own account.

pub mod torbox;

pub use torbox::{ApiKey, CachedFile, FileHint, TorBox, TorBoxError};
