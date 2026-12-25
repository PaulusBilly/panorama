//! Persisted account sessions backed by the Stremio core.
//!
//! Install [`env::PanoramaEnv`] once before starting a session. Only one live
//! session uses the process-wide Env; starting another waits for its release.
//! Dropping a session cancels concurrent effects and drains queued persistence
//! in the background. A subsequent start waits for this cleanup.
//! Tests swapping Env state must hold `env::TEST_MUTEX` for their entire lifetime,
//! including all sessions and runtime cleanup.

mod continue_watching;
pub mod env;
mod error;
mod events;
mod fetch;
mod manage;
mod marks;
mod migration;
mod model;
mod preferences;
mod problem;
mod progress;
mod session;
mod types;

pub use continue_watching::ContinueItem;
pub use error::{CoreError, CoreErrorKind};
pub use manage::{FetchedManifest, PreviewFetch};
pub use problem::{Cause, ConnectionProblem, recent_problems};
pub use progress::{
    EpisodePointer, FilmMeta, PlaybackSample, PlaybackTarget, ResumePoint, Standing,
};
pub use session::CoreSession;
pub use types::{AddonSummary, CoreChange, Descriptor, Profile};

/// Whether the server behind an addon's manifest URL answers within `deadline`, over the
/// same client addon requests use.
pub async fn reach(url: url::Url, deadline: std::time::Duration) -> crate::addons::Health {
    let Ok(state) = env::PanoramaEnv::state() else {
        return crate::addons::Health::Unreachable;
    };
    let runtime = state.runtime.clone();
    runtime
        .spawn(fetch::reach(state, url, deadline))
        .await
        .unwrap_or(crate::addons::Health::Unreachable)
}

#[cfg(test)]
mod tests;
