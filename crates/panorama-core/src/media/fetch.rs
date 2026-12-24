//! Manual HTTP redirects.

use super::{MediaError, Notice};
use crate::{
    destination::{forbidden_address, is_forbidden},
    guarded::{GuardedClient, GuardedError},
};
use bytes::Bytes;
use futures::{Stream, StreamExt, future::BoxFuture};
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use std::{fmt, net::IpAddr, pin::Pin, sync::Arc, time::Duration};

/// HTTP source without URL credentials, with redacted diagnostics, plus the request headers
/// its addon says the server needs (`behaviorHints.proxyHeaders.request`), which may carry a
/// cookie or token and are as secret as the URL.
#[derive(Clone, PartialEq, Eq)]
pub struct MediaSource {
    url: reqwest::Url,
    headers: Arc<[(HeaderName, HeaderValue)]>,
}

/// Most headers an addon may attach to one source.
const MAX_HEADERS: usize = 16;
/// Longest header value an addon may attach.
const MAX_HEADER_VALUE: usize = 4096;
/// Total bytes of names and values an addon may attach to one source.
const MAX_HEADER_BYTES: usize = 8192;

impl MediaSource {
    /// Validates scheme and rejects URL credentials.
    pub fn new(value: &str) -> Result<Self, MediaError> {
        let url = reqwest::Url::parse(value).map_err(|_| MediaError::InvalidDestination)?;
        Self::validate(url)
    }
    /// [`Self::new`] with the request headers an addon requires for this source. Headers that
    /// would break ranged transfers or the connection, or that are malformed or over the
    /// limits, are left out rather than failing the source.
    pub fn with_headers<'a>(
        value: &str,
        headers: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self, MediaError> {
        let mut source = Self::new(value)?;
        let mut kept = Vec::new();
        let mut bytes = 0usize;
        for (name, value) in headers {
            if kept.len() == MAX_HEADERS {
                break;
            }
            let length = name.len().saturating_add(value.len());
            if value.len() > MAX_HEADER_VALUE || bytes.saturating_add(length) > MAX_HEADER_BYTES {
                continue;
            }
            let (Ok(name), Ok(value)) = (
                HeaderName::from_bytes(name.trim().as_bytes()),
                HeaderValue::from_str(value.trim()),
            ) else {
                continue;
            };
            if reserved(&name) || kept.iter().any(|(kept, _)| *kept == name) {
                continue;
            }
            bytes += length;
            kept.push((name, value));
        }
        source.headers = kept.into();
        Ok(source)
    }
    fn validate(url: reqwest::Url) -> Result<Self, MediaError> {
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.host_str().is_none()
            || url
                .host_str()
                .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
                .is_some_and(forbidden_address)
        {
            return Err(MediaError::InvalidDestination);
        }
        Ok(Self {
            url,
            headers: Arc::new([]),
        })
    }
    /// The source a redirect points to. It keeps the addon's headers for the same origin; to
    /// another origin only the few that can't carry a secret follow, since an addon's token may
    /// sit under any name.
    fn redirect(&self, location: &str) -> Result<Self, MediaError> {
        let url = self
            .url
            .join(location)
            .map_err(|_| MediaError::InvalidDestination)?;
        let same_origin = url.origin() == self.url.origin();
        let mut next = Self::validate(url)?;
        next.headers = self
            .headers
            .iter()
            .filter(|(name, _)| same_origin || public(name))
            .cloned()
            .collect();
        Ok(next)
    }
    /// The notice clip `next`, where this source redirects, is; `None` when it's the video. Only
    /// the addon's own server sends one, so a file host's `/static/` folder is left alone.
    fn notice(&self, next: &Self) -> Option<Notice> {
        (next.url.origin() == self.url.origin())
            .then(|| Notice::at(next.url.path()))
            .flatten()
    }
    /// Returns the secret transport URL for the HTTP client or resolver only.
    pub fn as_str(&self) -> &str {
        self.url.as_str()
    }
    /// Whether the addon requires request headers, which only Panorama's proxy can send.
    pub fn has_headers(&self) -> bool {
        !self.headers.is_empty()
    }
    /// The addon's required request headers; secret, never log them.
    pub fn headers(&self) -> &[(HeaderName, HeaderValue)] {
        &self.headers
    }
}

/// Headers Panorama sets itself for ranged, uncompressed, uncached transfers, or that belong
/// to the connection rather than the request.
fn reserved(name: &HeaderName) -> bool {
    use http::header::*;
    [
        HOST,
        CONNECTION,
        CONTENT_LENGTH,
        TRANSFER_ENCODING,
        TE,
        TRAILER,
        UPGRADE,
        PROXY_AUTHORIZATION,
        PROXY_AUTHENTICATE,
        RANGE,
        IF_RANGE,
        IF_MATCH,
        IF_NONE_MATCH,
        IF_MODIFIED_SINCE,
        IF_UNMODIFIED_SINCE,
        EXPECT,
        ACCEPT_ENCODING,
        CACHE_CONTROL,
    ]
    .contains(name)
        || name.as_str() == "keep-alive"
        || name.as_str().starts_with("proxy-")
}

/// Headers that hosts check but that carry no secret, so they may follow a redirect to
/// another origin.
fn public(name: &HeaderName) -> bool {
    use http::header::*;
    [USER_AGENT, REFERER, ORIGIN, ACCEPT, ACCEPT_LANGUAGE].contains(name)
}
impl fmt::Debug for MediaSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MediaSource([REDACTED])")
    }
}

/// Streaming body; all errors must be sanitized MediaError values.
pub type MediaBody = Pin<Box<dyn Stream<Item = Result<Bytes, MediaError>> + Send>>;

/// Injected upstream request, independent of reqwest.
#[derive(Clone, Debug)]
pub struct FetchRequest {
    /// GET or HEAD.
    pub method: Method,
    /// Range and representation validators.
    pub headers: HeaderMap,
}

/// Upstream response with a validated final redirect URL.
pub struct FetchResponse {
    /// HTTP status code.
    pub status: u16,
    /// Upstream representation headers.
    pub headers: HeaderMap,
    /// Streaming response body.
    pub body: MediaBody,
    /// Final destination, redacted by MediaSource's Debug implementation.
    pub final_source: MediaSource,
}

/// Injectable upstream transport. Dropping its future/body cancels the request.
pub trait MediaFetch: Send + Sync {
    /// Issues one request with manual redirect validation.
    fn fetch(
        &self,
        source: MediaSource,
        request: FetchRequest,
    ) -> BoxFuture<'static, Result<FetchResponse, MediaError>>;

    /// A player has come to wait for proxy chunk `index`, asked for before it did. Servers have
    /// no use for this.
    fn hurry(&self, _index: u64) {}
}

/// Reqwest transport using rustls, no cookie jar and no automatic redirects. Each hop is
/// checked and sent on its own, so the guard sees every address.
pub struct HttpMediaFetch {
    client: Arc<GuardedClient>,
}
impl HttpMediaFetch {
    /// Constructs a transport with no decompression or cookies.
    pub fn new() -> Result<Self, MediaError> {
        Self::from_client(GuardedClient::new(Self::builder))
    }
    fn builder() -> reqwest::ClientBuilder {
        reqwest::Client::builder()
            .use_rustls_tls()
            // Some CDNs answer 403 to a request with no User-Agent, which reads as an expired link.
            .user_agent(crate::http::USER_AGENT)
            .referer(false)
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
    }
    fn from_client(client: reqwest::Result<GuardedClient>) -> Result<Self, MediaError> {
        let client = Arc::new(client.map_err(|_| MediaError::Transport)?);
        Ok(Self { client })
    }
    #[cfg(test)]
    pub(crate) fn for_test(address: std::net::SocketAddr) -> Result<Self, MediaError> {
        let dns = crate::dns::SafeDns::offline();
        Self::from_client(GuardedClient::build(dns, None, || {
            Self::builder().resolve("upstream.invalid", address)
        }))
    }
}

fn transport_error(error: GuardedError) -> MediaError {
    if is_forbidden(&error) {
        MediaError::InvalidDestination
    } else {
        MediaError::Transport
    }
}
impl MediaFetch for HttpMediaFetch {
    fn fetch(
        &self,
        source: MediaSource,
        request: FetchRequest,
    ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
        let client = self.client.clone();
        Box::pin(async move {
            let mut source = source;
            for hops in 0..=10 {
                let mut headers = request.headers.clone();
                headers.remove(http::header::COOKIE);
                headers.remove(http::header::AUTHORIZATION);
                // The addon's headers never replace the range and validators asked for here.
                for (name, value) in source.headers.iter() {
                    if !headers.contains_key(name) {
                        headers.insert(name.clone(), value.clone());
                    }
                }
                headers.insert(
                    http::header::CACHE_CONTROL,
                    http::HeaderValue::from_static("no-store"),
                );
                let response = client
                    .send(&source.url, |client| {
                        client
                            .request(request.method.clone(), source.url.clone())
                            .headers(headers.clone())
                    })
                    .await
                    .map_err(transport_error)?;
                let status = response.status().as_u16();
                if matches!(status, 301 | 302 | 303 | 307 | 308)
                    && let Some(location) = super::range::header(response.headers(), "location")
                {
                    if hops == 10 {
                        return Err(MediaError::RedirectLimit);
                    }
                    let next = source.redirect(location)?;
                    if let Some(notice) = source.notice(&next) {
                        return Err(MediaError::Notice(notice));
                    }
                    source = next;
                    continue;
                }
                let headers = response.headers().clone();
                let body = Box::pin(
                    response
                        .bytes_stream()
                        .map(|part| part.map_err(|_| MediaError::Transport)),
                );
                return Ok(FetchResponse {
                    status,
                    headers,
                    body,
                    final_source: source,
                });
            }
            Err(MediaError::RedirectLimit)
        })
    }
}

/// Downloads a small file whole, such as a subtitle: at most `limit` bytes, in at most
/// `patience` from start to end. Nothing here unpacks a compressed one, so a server that sends
/// it so anyway is refused.
pub async fn small_file(
    fetch: &dyn MediaFetch,
    source: MediaSource,
    limit: usize,
    patience: Duration,
) -> Result<Vec<u8>, MediaError> {
    let identity = HeaderValue::from_static("identity");
    let request = FetchRequest {
        method: Method::GET,
        headers: HeaderMap::from_iter([(http::header::ACCEPT_ENCODING, identity)]),
    };
    let download = async {
        let mut response = fetch.fetch(source, request).await?;
        if response.status != 200 {
            return Err(MediaError::Status(response.status));
        }
        let packed = response
            .headers
            .get_all(http::header::CONTENT_ENCODING)
            .iter()
            .any(|encoding| {
                !encoding
                    .as_bytes()
                    .trim_ascii()
                    .eq_ignore_ascii_case(b"identity")
            });
        if packed {
            return Err(MediaError::Representation("File is compressed"));
        }
        let mut bytes = Vec::new();
        while let Some(part) = response.body.next().await {
            let part = part?;
            if part.len() > limit - bytes.len() {
                return Err(MediaError::Representation("File is too large"));
            }
            bytes.extend_from_slice(&part);
        }
        Ok(bytes)
    };
    tokio::time::timeout(patience, download)
        .await
        .unwrap_or(Err(MediaError::Timeout))
}

#[cfg(test)]
mod tests;

/// Caller-supplied link refresh, shared by all failed ranges in a burst.
pub trait MediaResolver: Send + Sync {
    /// Resolves the original source to a fresh credential-free HTTP URL.
    fn resolve(&self, source: MediaSource) -> BoxFuture<'static, Result<MediaSource, MediaError>>;

    /// Every link that may lead to the same file as `source`, the likeliest first. The proxy
    /// takes the first that proves to: right size, right opening bytes.
    fn candidates(
        &self,
        source: MediaSource,
    ) -> BoxFuture<'static, Result<Vec<MediaSource>, MediaError>> {
        let resolved = self.resolve(source);
        Box::pin(async move { Ok(vec![resolved.await?]) })
    }
}

impl<F> MediaResolver for F
where
    F: Fn(MediaSource) -> BoxFuture<'static, Result<MediaSource, MediaError>> + Send + Sync,
{
    fn resolve(&self, source: MediaSource) -> BoxFuture<'static, Result<MediaSource, MediaError>> {
        self(source)
    }
}
