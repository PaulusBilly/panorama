//! A loopback relay between libmpv and YouTube's video servers. Every segment libmpv opens
//! itself costs a fresh connection and a redirect, a second or more each, and its HLS reader
//! opens the first one twice; through the relay it reads them from memory. The relay fetches
//! over pooled connections, starts on a clip's first segment as soon as the clip is known, and
//! stays a segment ahead of playback. Clips sit under unguessable paths on 127.0.0.1 only.
use crate::{
    media::{lock, token},
    net::Class,
};
use bytes::Bytes;
use futures::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::Full;
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use std::{
    collections::HashMap,
    convert::Infallible,
    net::Ipv4Addr,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, task::AbortHandle};
use url::Url;

/// Largest segment taken; a 1080p segment of a few seconds is a few megabytes.
const MAX_SEGMENT: usize = 16 * 1024 * 1024;
/// Clips kept; a hover and its banner use two, and older ones are long finished.
const KEEP_CLIPS: usize = 8;

/// How long after a failed accept the next one is tried, doubling up to the longest wait while
/// they keep failing.
const ACCEPT_AGAIN: Duration = Duration::from_millis(50);
const ACCEPT_AT_MOST: Duration = Duration::from_secs(1);
/// Most video held at once, over every clip. The one asked for longest ago goes first, and is
/// downloaded again if libmpv does come back for it.
const MAX_HELD: usize = 64 * 1024 * 1024;
const SEGMENT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REDIRECTS: usize = 3;
/// Segments kept behind the one asked for.
const KEEP_BEHIND: usize = 3;
/// Segments kept ahead of the one asked for: the next one, read ahead, and the one after, so
/// libmpv's return to the first segment after probing keeps its read-ahead. A seek back further
/// lets the rest go rather than holding every segment of the clip.
const KEEP_AHEAD: usize = 2;

type Fetch = Shared<BoxFuture<'static, Option<Bytes>>>;

/// A download under way on its own task, stopped on drop unless a reader is still taking it.
struct Download {
    fetch: Fetch,
    task: AbortHandle,
    /// When it was last asked for, by [`Relay::asked`].
    used: u64,
}

impl Download {
    /// The bytes it holds once it is done.
    fn held(&self) -> usize {
        self.fetch
            .peek()
            .and_then(Option::as_ref)
            .map_or(0, Bytes::len)
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Keeps a clip available. Dropping it forgets the clip and stops its downloads.
pub(super) struct Lease {
    relay: Weak<Relay>,
    token: String,
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(relay) = self.relay.upgrade() {
            lock(&relay.clips).remove(&self.token);
        }
    }
}

struct Clip {
    playlist: Bytes,
    /// A fragmented MP4 stream's header.
    init_source: Option<Url>,
    /// Its download, started with the first segment's.
    init: Mutex<Option<Download>>,
    /// Segments are MPEG-TS, or fragmented MP4 after a header.
    kind: &'static str,
    sources: Vec<Url>,
    /// Each segment's download, started ahead of need and dropped once played past.
    fetches: Mutex<Vec<Option<Download>>>,
    made: Instant,
}

pub(super) struct Relay {
    port: u16,
    http: reqwest::Client,
    clips: Mutex<HashMap<String, Arc<Clip>>>,
    /// Counts the segments asked for, which orders them by use.
    asked: AtomicU64,
    class: Class,
}

impl Relay {
    pub(super) async fn start(class: Class) -> Option<Arc<Self>> {
        let http = crate::http::builder()
            .https_only(true)
            .referer(false)
            .timeout(SEGMENT_TIMEOUT)
            // Segment links redirect to the server holding the video; only ever to another of
            // YouTube's video servers.
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() < MAX_REDIRECTS && is_video_server(attempt.url()) {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }))
            .build()
            .ok()?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.ok()?;
        let relay = Arc::new(Self {
            port: listener.local_addr().ok()?.port(),
            http,
            clips: Mutex::new(HashMap::new()),
            asked: AtomicU64::new(0),
            class,
        });
        let serving = Arc::downgrade(&relay);
        tokio::spawn(async move {
            let mut wait = ACCEPT_AGAIN;
            loop {
                let accepted = listener.accept().await;
                let Some(relay) = serving.upgrade() else {
                    break;
                };
                let Ok((stream, peer)) = accepted else {
                    // Such as a connection given up before it was taken, or too many open files.
                    drop(relay);
                    tokio::time::sleep(wait).await;
                    wait = (wait * 2).min(ACCEPT_AT_MOST);
                    continue;
                };
                wait = ACCEPT_AGAIN;
                if !peer.ip().is_loopback() {
                    continue;
                }
                tokio::spawn(async move {
                    let service = service_fn(move |request| {
                        let relay = relay.clone();
                        async move { Ok::<_, Infallible>(relay.answer(request).await) }
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        Some(relay)
    }

    /// Serves `segments` (seconds, link), after the header segment `init` if the stream has
    /// one, as a playlist and returns its loopback link, good while the lease is held. Starts
    /// downloading at once.
    pub(super) fn add(
        self: &Arc<Self>,
        init: Option<Url>,
        segments: &[(f64, Url)],
    ) -> Option<(String, Lease)> {
        let longest = segments
            .iter()
            .map(|(seconds, _)| seconds.ceil() as u64)
            .max()?;
        let (version, kind, extension) = match init {
            Some(_) => (6, "video/mp4", "m4s"),
            None => (3, "video/mp2t", "ts"),
        };
        let mut playlist = format!(
            "#EXTM3U\n#EXT-X-VERSION:{version}\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-TARGETDURATION:{longest}\n"
        );
        if init.is_some() {
            playlist.push_str("#EXT-X-MAP:URI=\"init.mp4\"\n");
        }
        for (index, (seconds, _)) in segments.iter().enumerate() {
            playlist.push_str(&format!("#EXTINF:{seconds},\n{index}.{extension}\n"));
        }
        playlist.push_str("#EXT-X-ENDLIST\n");
        let token = token().ok()?;
        let clip = Arc::new(Clip {
            playlist: Bytes::from(playlist),
            init: Mutex::new(init.clone().map(|url| self.download(url))),
            init_source: init,
            kind,
            sources: segments.iter().map(|(_, url)| url.clone()).collect(),
            fetches: Mutex::new(segments.iter().map(|_| None).collect()),
            made: Instant::now(),
        });
        {
            let mut clips = lock(&self.clips);
            while clips.len() >= KEEP_CLIPS {
                let Some(oldest) = clips
                    .iter()
                    .min_by_key(|(_, clip)| clip.made)
                    .map(|(token, _)| token.clone())
                else {
                    break;
                };
                clips.remove(&oldest);
            }
            clips.insert(token.clone(), clip.clone());
        }
        self.fetch(&clip, 0, 0);
        let link = format!("http://127.0.0.1:{}/{token}/index.m3u8", self.port);
        let relay = Arc::downgrade(self);
        Some((link, Lease { relay, token }))
    }

    /// Segment `index`'s download, started if it is not under way, while segment `asked` is
    /// read. Segments well behind that are let go: playback has moved on. A few stay, since
    /// libmpv's HLS reader goes back to the first segment after probing it to seek within it.
    /// Segments well ahead, left from before a seek back, are let go too.
    fn fetch(self: &Arc<Self>, clip: &Clip, index: usize, asked: usize) -> Option<Fetch> {
        let url = clip.sources.get(index)?.clone();
        let mut fetches = lock(&clip.fetches);
        for (slot, fetch) in fetches.iter_mut().enumerate() {
            if !kept(asked, slot) {
                *fetch = None;
            }
        }
        let download = fetches[index].get_or_insert_with(|| self.download(url));
        download.used = self.asked.fetch_add(1, Ordering::Relaxed);
        Some(download.fetch.clone())
    }

    /// Lets go of the segments asked for longest ago until what is held fits [`MAX_HELD`]. A
    /// response being sent keeps its own hold on the bytes.
    fn trim(&self) {
        let clips = lock(&self.clips);
        let mut total: usize = (clips.values())
            .map(|clip| lock(&clip.init).as_ref().map_or(0, Download::held))
            .sum();
        let mut held = Vec::new();
        for clip in clips.values() {
            for (slot, download) in lock(&clip.fetches).iter().enumerate() {
                if let Some(download) = download
                    && download.held() > 0
                {
                    total += download.held();
                    held.push((download.used, clip, slot, download.held()));
                }
            }
        }
        held.sort_unstable_by_key(|(used, ..)| *used);
        for (used, clip, slot, bytes) in held {
            if total <= MAX_HELD {
                break;
            }
            // One asked for again meanwhile stays.
            if (lock(&clip.fetches)[slot])
                .take_if(|download| download.used == used)
                .is_some()
            {
                total -= bytes;
            }
        }
    }

    /// Downloads `url`, starting now rather than when first awaited.
    fn download(self: &Arc<Self>, url: Url) -> Download {
        let (http, class) = (self.http.clone(), self.class.clone());
        let fetch = async move {
            let _permit = class.admit().await;
            download(&http, url).await
        }
        .boxed()
        .shared();
        let (done, relay) = (fetch.clone(), Arc::downgrade(self));
        let task = tokio::spawn(async move {
            done.await;
            if let Some(relay) = relay.upgrade() {
                relay.trim();
            }
        });
        Download {
            fetch,
            task: task.abort_handle(),
            used: 0,
        }
    }

    async fn answer(self: Arc<Self>, request: Request<Incoming>) -> Response<Full<Bytes>> {
        if request.method() != Method::GET {
            return respond(StatusCode::METHOD_NOT_ALLOWED, "", Bytes::new());
        }
        let Some((token, file)) = request
            .uri()
            .path()
            .strip_prefix('/')
            .and_then(|path| path.split_once('/'))
        else {
            return respond(StatusCode::NOT_FOUND, "", Bytes::new());
        };
        let Some(clip) = lock(&self.clips).get(token).cloned() else {
            return respond(StatusCode::NOT_FOUND, "", Bytes::new());
        };
        if file == "index.m3u8" {
            return respond(
                StatusCode::OK,
                "application/vnd.apple.mpegurl",
                clip.playlist.clone(),
            );
        }
        if file == "init.mp4"
            && let Some(url) = &clip.init_source
        {
            let fetch = lock(&clip.init)
                .get_or_insert_with(|| self.download(url.clone()))
                .fetch
                .clone();
            return match fetch.await {
                Some(bytes) => respond(StatusCode::OK, "video/mp4", bytes),
                None => {
                    // Let a later request try again.
                    *lock(&clip.init) = None;
                    respond(StatusCode::BAD_GATEWAY, "", Bytes::new())
                }
            };
        }
        let Some(index) = file
            .strip_suffix(".ts")
            .or_else(|| file.strip_suffix(".m4s"))
            .and_then(|index| index.parse::<usize>().ok())
        else {
            return respond(StatusCode::NOT_FOUND, "", Bytes::new());
        };
        let Some(fetch) = self.fetch(&clip, index, index) else {
            return respond(StatusCode::NOT_FOUND, "", Bytes::new());
        };
        // Stay a segment ahead.
        self.fetch(&clip, index + 1, index);
        match fetch.await {
            Some(bytes) => respond(StatusCode::OK, clip.kind, bytes),
            None => {
                // Let a later request try again.
                if let Some(slot) = lock(&clip.fetches).get_mut(index) {
                    *slot = None;
                }
                respond(StatusCode::BAD_GATEWAY, "", Bytes::new())
            }
        }
    }
}

/// Whether segment `slot` stays downloaded while segment `asked` is read.
fn kept(asked: usize, slot: usize) -> bool {
    slot + KEEP_BEHIND >= asked && slot <= asked + KEEP_AHEAD
}

pub(super) fn is_video_server(url: &Url) -> bool {
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|host| host.ends_with(".googlevideo.com"))
}

async fn download(http: &reqwest::Client, url: Url) -> Option<Bytes> {
    let mut response = http.get(url).send().await.ok()?;
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|length| length > MAX_SEGMENT as u64)
    {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > MAX_SEGMENT {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(Bytes::from(body))
}

fn respond(status: StatusCode, kind: &str, body: Bytes) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(body));
    *response.status_mut() = status;
    if !kind.is_empty()
        && let Ok(kind) = header::HeaderValue::from_str(kind)
    {
        response.headers_mut().insert(header::CONTENT_TYPE, kind);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_few_segments_either_side_of_the_one_read() {
        let window = |asked| {
            (0..20)
                .filter(|&slot| kept(asked, slot))
                .collect::<Vec<_>>()
        };
        assert_eq!(window(0), [0, 1, 2]);
        assert_eq!(window(1), [0, 1, 2, 3]);
        assert_eq!(window(10), [7, 8, 9, 10, 11, 12]);
        // A seek back from segment 18 to 2 lets segment 18 and its read-ahead go.
        assert!(!window(2).contains(&18));
    }

    /// Serves nothing: its video server refuses every connection.
    async fn unreachable(relay: &Arc<Relay>) -> (String, Lease, Arc<Clip>) {
        let url = Url::parse("https://127.0.0.1:1/video").unwrap();
        let segments = vec![(5.0, url.clone()); 8];
        let (link, lease) = relay.add(Some(url), &segments).unwrap();
        let clip = lock(&relay.clips)[&lease.token].clone();
        (link, lease, clip)
    }

    #[tokio::test]
    async fn reading_ahead_keeps_the_segments_just_played() {
        let relay = Relay::start(Class::default()).await.unwrap();
        let (_, _lease, clip) = unreachable(&relay).await;
        for slot in 1..=4 {
            relay.fetch(&clip, slot, slot);
        }
        relay.fetch(&clip, 5, 4);
        let held = |slot: usize| lock(&clip.fetches)[slot].is_some();
        assert_eq!([0, 1, 4, 5].map(held), [false, true, true, true]);
    }

    #[tokio::test]
    async fn a_header_that_failed_is_downloaded_again() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let relay = Relay::start(Class::default()).await.unwrap();
        let (link, _lease, clip) = unreachable(&relay).await;
        let path = Url::parse(&link)
            .unwrap()
            .path()
            .replace("index.m3u8", "init.mp4");
        let ask = async || {
            let mut socket = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, relay.port))
                .await
                .unwrap();
            let request = format!("GET {path} HTTP/1.1\r\nhost: a\r\nconnection: close\r\n\r\n");
            socket.write_all(request.as_bytes()).await.unwrap();
            let mut answer = String::new();
            socket.read_to_string(&mut answer).await.unwrap();
            answer[9..12].to_owned()
        };
        assert_eq!(ask().await, "502");
        assert!(lock(&clip.init).is_none(), "the failure is not kept");
        assert_eq!(ask().await, "502", "asked for again");
    }

    #[tokio::test]
    async fn holds_64_mib_over_every_clip_and_lets_the_longest_unused_go() {
        const SEGMENT: usize = 16 * 1024 * 1024;
        let relay = Relay::start(Class::default()).await.unwrap();
        let bytes = Bytes::from(vec![0; SEGMENT]);
        let downloaded = async |used| {
            let fetch = std::future::ready(Some(bytes.clone())).boxed().shared();
            fetch.clone().await;
            let task = tokio::spawn(async {}).abort_handle();
            Some(Download { fetch, task, used })
        };
        let clip = async |used: [u64; 2]| {
            Arc::new(Clip {
                playlist: Bytes::new(),
                init_source: None,
                init: Mutex::default(),
                kind: "video/mp2t",
                sources: vec![],
                fetches: Mutex::new(vec![downloaded(used[0]).await, downloaded(used[1]).await]),
                made: Instant::now(),
            })
        };
        let there = |clip: &Clip| {
            let fetches = lock(&clip.fetches);
            [fetches[0].is_some(), fetches[1].is_some()]
        };
        let (first, second) = (clip([1, 4]).await, clip([2, 3]).await);
        for (token, clip) in [("a", &first), ("b", &second)] {
            lock(&relay.clips).insert(token.into(), clip.clone());
        }
        relay.trim();
        assert_eq!((there(&first), there(&second)), ([true; 2], [true; 2]));

        let third = clip([5, 6]).await;
        lock(&relay.clips).insert("c".into(), third.clone());
        relay.trim();
        assert_eq!(there(&first), [false, true]);
        assert_eq!(there(&second), [false, true]);
        assert_eq!(there(&third), [true; 2]);
    }
}
