//! Persisted account sessions backed by the Stremio core.
//!
//! Install [`env::PanoramaEnv`] once before starting a session. Only one live
//! session uses the process-wide Env; starting another waits for its release.
//! Dropping a session cancels concurrent effects and drains queued persistence
//! in the background. A subsequent start waits for this cleanup.
//! Tests swapping Env state must hold `env::TEST_MUTEX` for their entire lifetime,
//! including all sessions and runtime cleanup.

mod continue_watching;
mod dns;
pub mod env;
mod error;
mod events;
mod fetch;
mod manage;
mod migration;
mod model;
mod preferences;
mod progress;
mod session;
mod types;

pub use continue_watching::ContinueItem;
pub use error::{CoreError, CoreErrorKind};
pub use manage::{FetchedManifest, PreviewFetch};
pub use progress::{FilmMeta, PlaybackSample, PlaybackTarget, ResumePoint};
pub use session::CoreSession;
pub use types::{AddonSummary, CoreChange, Descriptor, Profile};

#[cfg(test)]
mod tests;
