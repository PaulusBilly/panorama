//! Qualification for opt-in direct playback, where the player fetches the source itself
//! instead of reading it through the loopback proxy.
//!
//! The player's HTTP client follows redirects and resolves names on its own, so a source
//! goes direct only after this module's probe, made with the proxy's own transport
//! (manual redirect validation, local destinations refused, no cookies or credentials),
//! finds a TLS byte-range file. The player is then handed the probed final URL, so it
//! normally sees no redirect at all. Anything else stays on the proxy.

use super::{
    MediaError,
    fetch::{FetchRequest, MediaFetch, MediaSource},
    range::{header, validate_media_range},
};
use http::{HeaderMap, HeaderValue, Method};
use std::{fmt, time::Duration};

/// How long qualification may hold up startup before the proxy takes over.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// A source the player may fetch directly; Debug never shows the URL.
pub struct DirectSource {
    /// Final, validated source to hand to the player.
    pub source: MediaSource,
    /// Representation size in bytes.
    pub size: u64,
}

impl fmt::Debug for DirectSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DirectSource([REDACTED], {} bytes)", self.size)
    }
}

/// Why a source stays on the proxy. Carries no URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProxyReason {
    /// Plain HTTP, before or after redirects.
    Cleartext,
    /// No byte ranges, so seeking and resuming need the proxy's passthrough handling.
    NotRanged,
    /// A playlist or manifest the player would expand into further requests.
    Manifest,
    /// The probe failed or timed out; the proxy has its own retries.
    Probe(MediaError),
}

impl ProxyReason {
    /// Short label for diagnostics.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Cleartext => "cleartext",
            Self::NotRanged => "not_ranged",
            Self::Manifest => "manifest",
            Self::Probe(_) => "probe_failed",
        }
    }
}

/// Probes `source` and decides whether the player may fetch it directly.
pub async fn qualify(
    fetch: &dyn MediaFetch,
    source: MediaSource,
) -> Result<DirectSource, ProxyReason> {
    if !tls(&source) {
        return Err(ProxyReason::Cleartext);
    }
    let direct = probe(fetch, source).await?;
    if !tls(&direct.source) {
        return Err(ProxyReason::Cleartext);
    }
    Ok(direct)
}

/// The byte-range and content checks of [`qualify`] without its TLS requirement, for
/// loopback measurement only.
pub async fn probe(
    fetch: &dyn MediaFetch,
    source: MediaSource,
) -> Result<DirectSource, ProxyReason> {
    let mut headers = HeaderMap::new();
    headers.insert(http::header::RANGE, HeaderValue::from_static("bytes=0-0"));
    let request = FetchRequest {
        method: Method::GET,
        headers,
    };
    let response = tokio::time::timeout(PROBE_TIMEOUT, fetch.fetch(source, request))
        .await
        .map_err(|_| ProxyReason::Probe(MediaError::Timeout))?
        .map_err(ProxyReason::Probe)?;
    match response.status {
        206 => {}
        200..=299 => return Err(ProxyReason::NotRanged),
        status => return Err(ProxyReason::Probe(MediaError::Status(status))),
    }
    if header(&response.headers, "content-type").is_some_and(manifest) {
        return Err(ProxyReason::Manifest);
    }
    let range =
        validate_media_range(&response.headers, 0, 0, None).map_err(|_| ProxyReason::NotRanged)?;
    Ok(DirectSource {
        source: response.final_source,
        size: range.total,
    })
}

fn tls(source: &MediaSource) -> bool {
    source.as_str().starts_with("https://")
}

fn manifest(content_type: &str) -> bool {
    let kind = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    kind.starts_with("text/")
        || kind.contains("mpegurl")
        || kind.ends_with("+xml")
        || kind.ends_with("/xml")
        || kind == "application/json"
}

#[cfg(test)]
mod tests;
