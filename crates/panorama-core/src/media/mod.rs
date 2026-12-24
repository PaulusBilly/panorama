//! Loopback media transport.

pub mod cache;
pub mod fetch;
pub mod local;
pub mod policy;
pub mod proxy;
pub mod range;
pub mod retry;

use sha2::{Digest, Sha256};
use std::fmt;

/// What an addon's server says by redirecting a play to a short clip of its own, such as
/// `/static/downloading.mp4`. The clip plays like any video, so it must never be taken for one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    /// The provider is still fetching the file.
    NotReady,
    /// The provider or the addon is limiting requests.
    Limited,
    /// The addon's server failed.
    ServerError,
    /// The debrid account can't be used: unpaid, expired, or its key is refused.
    Account,
    /// The file can't be had: gone, refused, or a notice this version doesn't know.
    Unavailable,
}

impl Notice {
    /// The notice at `path`, a clip on an addon's own server: anything in `/static/`, or one of
    /// Torrentio's versioned clips, such as `/videos/downloading_v3.mp4`. A film may well sit in
    /// `/videos/`, so there only a known name with a version counts.
    fn at(path: &str) -> Option<Self> {
        let path = path.strip_suffix(".mp4")?;
        if let Some(name) = path.strip_prefix("/static/") {
            let name = name.rsplit('/').next().unwrap_or(name);
            return Some(Self::named(name).unwrap_or(Self::Unavailable));
        }
        let (name, version) = path.strip_prefix("/videos/")?.rsplit_once("_v")?;
        (!version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| Self::named(name))
            .flatten()
    }

    /// The notice a clip called `name` stands for, if it is a known one.
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "downloading" => Self::NotReady,
            "429"
            | "store_limit_exceeded"
            | "content_proxy_limit_reached"
            | "limit"
            | "limits_exceeded" => Self::Limited,
            "500" => Self::ServerError,
            "payment_required" | "payment-required" | "unauthorized" | "unauthorised"
            | "invalid_apikey" | "access_denied" | "expired_apikey" => Self::Account,
            "unavail"
            | "unavailable"
            | "download_failed"
            | "failed_download"
            | "failed_opening"
            | "failed_rar"
            | "failed_infringement"
            | "failed_too_big"
            | "failed_access"
            | "failed_unexpected"
            | "blocked_access" => Self::Unavailable,
            _ => return None,
        })
    }
}

/// Sanitized failures; transport diagnostics never retain source URLs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaError {
    /// Destination is not a credential-free HTTP URL.
    InvalidDestination,
    /// More than ten redirects were returned.
    RedirectLimit,
    /// Network or filesystem operation failed.
    Transport,
    /// No upstream bytes arrived before the watchdog deadline.
    Timeout,
    /// Operation was cancelled.
    Closed,
    /// Cache budgets cannot admit the requested buffer.
    Admission,
    MemoryBudget,
    ChunkTooLarge,
    /// The addon answered with a notice clip instead of the video.
    Notice(Notice),
    /// Upstream returned an unexpected status.
    Status(u16),
    /// Representation integrity failed.
    Representation(&'static str),
    /// Caller could not refresh the source.
    ResolverFailed,
    /// Refresh budget was exhausted.
    ResolveLimit,
}

impl MediaError {
    /// Whether the host turned down the link itself, so a fresh one may work. Some file hosts
    /// answer 400 once a link runs out, to the same request they served a moment before.
    pub fn link_refused(&self) -> bool {
        matches!(self, Self::Status(400 | 401 | 403 | 404 | 410))
    }

    /// Whether bytes were compared and proved to be another file's. Nothing after that can be
    /// trusted to continue what already played.
    pub(crate) fn other_file(&self) -> bool {
        matches!(
            self,
            Self::Representation(
                "Media content changed" | "Resolved media size changed" | "Media identity changed"
            )
        )
    }
}
impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDestination => f.write_str("Invalid media destination"),
            Self::RedirectLimit => f.write_str("Media redirect limit exceeded"),
            Self::Transport => f.write_str("Media transfer failed"),
            Self::Timeout => f.write_str("Media request timed out"),
            Self::Closed => f.write_str("Media request aborted"),
            Self::Admission => f.write_str("Media cache admission failed"),
            Self::MemoryBudget => {
                f.write_str("Media cache memory budget must be at least 2097152 bytes")
            }
            Self::ChunkTooLarge => f.write_str("Media chunk exceeds cache memory budget"),
            Self::Notice(notice) => write!(f, "Media replaced by a notice ({notice:?})"),
            Self::Status(status) => write!(f, "Unexpected media response {status}"),
            Self::Representation(reason) => f.write_str(reason),
            Self::ResolverFailed => f.write_str("Media resolver failed"),
            Self::ResolveLimit => f.write_str("Media resolution limit exceeded"),
        }
    }
}

impl std::error::Error for MediaError {}

/// One fingerprint of all these parts, in this order. Where one ends and the next starts counts.
pub fn fingerprint(parts: &[&[u8]]) -> crate::subtitle_sync::Fingerprint {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    hash.finalize().into()
}

pub(crate) fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn token() -> Result<String, MediaError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| MediaError::Transport)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}
