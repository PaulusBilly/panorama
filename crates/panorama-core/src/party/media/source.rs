//! The shared file as an upstream of the media proxy, so the player reads it like any other
//! source.
use std::{ops::Range, sync::Arc, time::Duration};

use futures::{StreamExt, future::BoxFuture, stream};
use http::{HeaderMap, HeaderValue, Method, header};

use super::{
    CHUNK, PIECE_BYTES,
    node::{CHUNK_MOST, Node},
    wire::SharedInfo,
};
use crate::media::{
    MediaError,
    fetch::{FetchRequest, FetchResponse, MediaFetch, MediaSource},
    proxy::{MediaProxy, ProxyOptions, waited_for},
};

/// Chunks one player loads at once. More would only make them compete for the same few uploads.
const PARALLEL: usize = 4;

/// Answers for one shared file only: the address in a request must be [`PartyFetch::source`]'s.
#[derive(Clone)]
pub struct PartyFetch(Arc<Node>);

impl PartyFetch {
    pub(super) fn new(node: Arc<Node>) -> Self {
        Self(node)
    }

    /// What to open in the proxy.
    pub fn source(&self) -> MediaSource {
        let (generation, size) = (self.0.generation, self.0.size);
        SharedInfo { generation, size }.source()
    }

    /// The player's proxy for this file, with `options` fitted to it. A piece only shows once it
    /// is whole and checked, and may wait behind what others are being sent, so the proxy has to
    /// wait longer for a byte than it does for a server. Nothing of the file is written to this
    /// machine's disk.
    pub async fn proxy(&self, mut options: ProxyOptions) -> Result<MediaProxy, MediaError> {
        options.cache.max_disk_bytes = 0;
        let options = ProxyOptions {
            stall_timeout: options
                .stall_timeout
                .max(CHUNK_MOST + Duration::from_secs(5)),
            connections: options.connections.min(PARALLEL),
            from_peers: true,
            ..options
        };
        MediaProxy::with_fetch(options, Arc::new(self.clone()), None).await
    }

    fn respond(
        &self,
        source: MediaSource,
        request: &FetchRequest,
    ) -> Result<FetchResponse, MediaError> {
        if source != self.source() {
            return Err(MediaError::InvalidDestination);
        }
        let size = self.0.size;
        let etag = format!("\"{}\"", self.0.generation);
        let current = (request.headers.get(header::IF_RANGE))
            .is_none_or(|value| value.as_bytes() == etag.as_bytes());
        let range = match request.headers.get(header::RANGE).filter(|_| current) {
            None => None,
            Some(range) => Some(
                range
                    .to_str()
                    .ok()
                    .and_then(|range| byte_range(range, size))
                    .ok_or(MediaError::Status(416))?,
            ),
        };
        let status = if range.is_some() { 206 } else { 200 };
        let bytes = range.unwrap_or(0..size);
        let mut headers = HeaderMap::new();
        let mut set = |name, value: String| {
            headers.insert(name, HeaderValue::from_str(&value).expect("plain ASCII"));
        };
        set(header::ETAG, etag);
        set(header::ACCEPT_RANGES, "bytes".into());
        set(header::CONTENT_TYPE, "application/octet-stream".into());
        set(
            header::CONTENT_LENGTH,
            (bytes.end - bytes.start).to_string(),
        );
        if status == 206 {
            let (start, last) = (bytes.start, bytes.end - 1);
            set(
                header::CONTENT_RANGE,
                format!("bytes {start}-{last}/{size}"),
            );
        }
        let body = if request.method == Method::HEAD {
            stream::empty().boxed()
        } else {
            self.body(bytes, waited_for(&request.headers))
        };
        Ok(FetchResponse {
            status,
            headers,
            body,
            final_source: source,
        })
    }

    /// The pieces that make up `bytes`, each as soon as it is here and checked. `urgent` when a
    /// player waits for the first of them.
    fn body(&self, bytes: Range<u64>, urgent: bool) -> crate::media::fetch::MediaBody {
        let node = self.0.clone();
        let first = bytes.start / CHUNK;
        stream::try_unfold((bytes, None), move |(left, reading)| {
            let node = node.clone();
            async move {
                if left.is_empty() {
                    return Ok(None);
                }
                let index = left.start / CHUNK;
                let reading = match reading {
                    Some((chunk, reading)) if chunk == index => reading,
                    _ => node.read(index, urgent && index == first),
                };
                let offset = (left.start % CHUNK) as usize;
                let piece = reading.piece(offset / PIECE_BYTES).await?;
                let from = offset % PIECE_BYTES;
                let wanted = usize::try_from(left.end - left.start).unwrap_or(usize::MAX);
                let part = piece.slice(from..piece.len().min(from.saturating_add(wanted)));
                let next = left.start + part.len() as u64;
                Ok(Some((part, (next..left.end, Some((index, reading))))))
            }
        })
        .boxed()
    }
}

impl MediaFetch for PartyFetch {
    fn fetch(
        &self,
        source: MediaSource,
        request: FetchRequest,
    ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
        let response = self.respond(source, &request);
        Box::pin(async move { response })
    }

    fn hurry(&self, index: u64) {
        self.0.hurry(index);
    }
}

/// One `bytes=a-b`, `bytes=a-` or `bytes=-n` range within `size`.
fn byte_range(range: &str, size: u64) -> Option<Range<u64>> {
    let (from, to) = range.strip_prefix("bytes=")?.split_once('-')?;
    let number = |text: &str| {
        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse::<u64>().ok())
            .flatten()
    };
    let range = if from.is_empty() {
        size.saturating_sub(number(to)?)..size
    } else {
        let last = if to.is_empty() { size - 1 } else { number(to)? };
        number(from)?..last.min(size - 1) + 1
    };
    (range.start < range.end).then_some(range)
}
