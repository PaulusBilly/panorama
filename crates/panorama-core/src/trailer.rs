//! Trailer clips for the hover preview: a film's YouTube trailer from Cinemeta, turned into a
//! video-only HLS playlist that libmpv can open directly. Asks YouTube the way its visionOS app
//! does, whose answer carries plain playlist links (no signature puzzles to solve), so a lookup
//! is a few small requests instead of a bundled downloader. The stream's own playlist is read
//! here, cut to start where the clip does, and served to libmpv through a loopback relay
//! ([`relay`]) that has the segments ready before libmpv asks.
mod relay;

use crate::net::Class;
use relay::{Lease, Relay};
use serde_json::Value;
use std::{
    collections::HashMap,
    hash::Hash,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(8);
const CINEMETA: &str = "https://v3-cinemeta.strem.io/meta";
const YOUTUBE: &str = "https://www.youtube.com";
/// The client YouTube's own visionOS app identifies as. YouTube retires old clients now and then;
/// when lookups start failing with `Refused`, these are what to update.
const CLIENT_NAME: &str = "VISIONOS";
const CLIENT_ID: &str = "101";
const CLIENT_VERSION: &str = "1.02";
const CLIENT_OS: &str = "26.5.23O471";
const CLIENT_DEVICE: &str = "RealityDevice17,1";
const CLIENT_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 \
     (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
/// A visitor ID is good for hours; refresh well before.
const VISITOR_FOR: Duration = Duration::from_secs(60 * 60);
/// Playlist links expire after about six hours.
const PLAYLIST_FOR: Duration = Duration::from_secs(60 * 60);
/// Films, videos and playlists each remembered at once. A session that previews hundreds of
/// films keeps only the latest; a stream's playlist alone can run to hundreds of kilobytes.
const REMEMBERED: usize = 32;
/// Largest response read from any of these services.
const MAX_BODY: usize = 2 * 1024 * 1024;
/// Where a clip starts, as a share of the trailer: past the rating card and studio logos that
/// trailers open on.
const START_SHARE: f64 = 0.08;
/// Widest stream taken, matching the 1080p clips are drawn at. A 1440p stream drawn down cost
/// about a full core on an M1 for the 30 seconds a trailer plays; 1080p, decoded in hardware,
/// about half.
const MAX_STREAM_WIDTH: u32 = 1920;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrailerError {
    /// The film has no trailer, or YouTube will not play it here.
    Unavailable,
    /// YouTube refused this client.
    Refused,
    Network,
}

/// Looks up and caches trailers. Clone-free: share it behind an `Arc`.
pub struct TrailerClient {
    http: reqwest::Client,
    visitor: Mutex<Option<(String, Instant)>>,
    /// Film ID to its YouTube video IDs, empty for a film without one.
    videos: Mutex<Recent<String, Vec<String>>>,
    playlists: Mutex<Recent<String, Variant>>,
    /// A stream's own playlist, by its link.
    segments: Mutex<Recent<Url, String>>,
    relay: tokio::sync::OnceCell<Option<Arc<Relay>>>,
    class: Class,
}

impl TrailerClient {
    pub fn new() -> Result<Self, TrailerError> {
        let http = crate::http::builder()
            .https_only(true)
            .referer(false)
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() < 3 && cinemeta_host(attempt.url()) {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }))
            .build()
            .map_err(|_| TrailerError::Network)?;
        Ok(Self {
            http,
            visitor: Mutex::new(None),
            videos: Mutex::new(Recent::default()),
            playlists: Mutex::new(Recent::default()),
            segments: Mutex::new(Recent::default()),
            relay: tokio::sync::OnceCell::new(),
            class: Class::default(),
        })
    }

    /// Makes every request, the clips' video included, wait its turn as `class`.
    pub fn at(self, class: Class) -> Self {
        Self { class, ..self }
    }

    /// The film's trailer at its best quality, ready for libmpv. `kind` is the addon type
    /// (`movie` or `series`); only IMDb IDs have Cinemeta trailers.
    pub async fn clip(&self, kind: &str, film_id: &str) -> Result<Trailer, TrailerError> {
        let variant = self.playlist(kind, film_id).await?;
        let cached = self
            .segments
            .lock()
            .ok()
            .and_then(|cache| cache.get(&variant.url));
        let media = match cached {
            Some(media) => media,
            None => {
                let media = self.text(self.http.get(variant.url.as_str())).await?;
                if let Ok(mut cache) = self.segments.lock() {
                    cache.insert(variant.url.clone(), media.clone());
                }
                media
            }
        };
        let cut = trim(&media).ok_or(TrailerError::Unavailable)?;
        let relay = self
            .relay
            .get_or_init(|| Relay::start(self.class.clone()))
            .await
            .as_ref()
            .ok_or(TrailerError::Network)?;
        let (playlist, lease) = relay
            .add(cut.init, &cut.segments)
            .ok_or(TrailerError::Network)?;
        Ok(Trailer {
            playlist,
            width: variant.width,
            _lease: lease,
        })
    }

    /// The video-only playlist of the film's first trailer YouTube will play. Cinemeta often
    /// lists several, and an early one may since have been removed, made private or blocked
    /// in this region.
    async fn playlist(&self, kind: &str, film_id: &str) -> Result<Variant, TrailerError> {
        let mut failure = TrailerError::Unavailable;
        for video in self.videos(kind, film_id).await? {
            match self.video_playlist(&video).await {
                Ok(variant) => return Ok(variant),
                // Another video won't get past a refusal or a dead network.
                Err(error @ (TrailerError::Refused | TrailerError::Network)) => return Err(error),
                Err(error) => failure = error,
            }
        }
        Err(failure)
    }

    /// The video-only playlist of YouTube video `video` at its best quality.
    async fn video_playlist(&self, video: &str) -> Result<Variant, TrailerError> {
        if let Some(variant) = self
            .playlists
            .lock()
            .ok()
            .and_then(|cache| cache.get(video))
        {
            return Ok(variant);
        }
        let master = self.master(video).await?;
        let text = self.text(self.http.get(master.as_str())).await?;
        let variant = best_variant(&text).ok_or(TrailerError::Unavailable)?;
        if let Ok(mut cache) = self.playlists.lock() {
            cache.insert(video.to_owned(), variant.clone());
        }
        Ok(variant)
    }

    /// The film's YouTube trailer IDs from Cinemeta, in its order, remembered for the session.
    async fn videos(&self, kind: &str, film_id: &str) -> Result<Vec<String>, TrailerError> {
        if let Some(known) = self.videos.lock().ok().and_then(|cache| cache.get(film_id)) {
            return Ok(known);
        }
        if !is_imdb_id(film_id) || !matches!(kind, "movie" | "series") {
            return Err(TrailerError::Unavailable);
        }
        let url = format!("{CINEMETA}/{kind}/{film_id}.json");
        let found = match self.json(self.http.get(url)).await {
            Ok(meta) => trailer_ids(&meta),
            Err(TrailerError::Unavailable) => Vec::new(),
            Err(error) => return Err(error),
        };
        if let Ok(mut cache) = self.videos.lock() {
            cache.insert(film_id.to_owned(), found.clone());
        }
        Ok(found)
    }

    /// The trailer's master HLS playlist.
    async fn master(&self, video: &str) -> Result<Url, TrailerError> {
        let visitor = self.visitor().await?;
        let body = serde_json::json!({
            "context": { "client": {
                "clientName": CLIENT_NAME,
                "clientVersion": CLIENT_VERSION,
                "deviceMake": "Apple",
                "deviceModel": CLIENT_DEVICE,
                "userAgent": CLIENT_AGENT,
                "osName": "visionOS",
                "osVersion": CLIENT_OS,
                "hl": "en",
                "visitorData": visitor,
            }},
            "videoId": video,
            "contentCheckOk": true,
            "racyCheckOk": true,
        });
        let request = self
            .http
            .post(format!("{YOUTUBE}/youtubei/v1/player?prettyPrint=false"))
            .header("User-Agent", CLIENT_AGENT)
            .header("X-Youtube-Client-Name", CLIENT_ID)
            .header("X-Youtube-Client-Version", CLIENT_VERSION)
            .header("X-Goog-Visitor-Id", &visitor)
            .header("Origin", YOUTUBE)
            .json(&body);
        let player = self.json(request).await?;
        if player
            .pointer("/playabilityStatus/status")
            .and_then(Value::as_str)
            == Some("LOGIN_REQUIRED")
        {
            // A stale visitor ID reads as a sign-in wall; ask for a new one next time.
            if let Ok(mut visitor) = self.visitor.lock() {
                *visitor = None;
            }
            return Err(TrailerError::Refused);
        }
        master_playlist(&player).ok_or(TrailerError::Unavailable)
    }

    async fn visitor(&self) -> Result<String, TrailerError> {
        if let Some((id, at)) = self.visitor.lock().ok().and_then(|cached| cached.clone())
            && at.elapsed() < VISITOR_FOR
        {
            return Ok(id);
        }
        let text = self
            .text(
                self.http
                    .get(format!("{YOUTUBE}/sw.js_data"))
                    .header("User-Agent", CLIENT_AGENT),
            )
            .await?;
        let id = visitor_id(&text).ok_or(TrailerError::Refused)?;
        if let Ok(mut cached) = self.visitor.lock() {
            *cached = Some((id.clone(), Instant::now()));
        }
        Ok(id)
    }

    async fn json(&self, request: reqwest::RequestBuilder) -> Result<Value, TrailerError> {
        let text = self.text(request).await?;
        serde_json::from_str(&text).map_err(|_| TrailerError::Unavailable)
    }

    async fn text(&self, request: reqwest::RequestBuilder) -> Result<String, TrailerError> {
        let _permit = self.class.admit().await;
        let mut response = request.send().await.map_err(|_| TrailerError::Network)?;
        match response.status().as_u16() {
            200 => {}
            404 => return Err(TrailerError::Unavailable),
            403 | 429 => return Err(TrailerError::Refused),
            _ => return Err(TrailerError::Network),
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| TrailerError::Network)? {
            if body.len() + chunk.len() > MAX_BODY {
                return Err(TrailerError::Network);
            }
            body.extend_from_slice(&chunk);
        }
        String::from_utf8(body).map_err(|_| TrailerError::Network)
    }
}

fn is_imdb_id(id: &str) -> bool {
    id.strip_prefix("tt").is_some_and(|digits| {
        (5..=10).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
    })
}

/// YouTube video IDs are eleven URL-safe base64 characters.
fn is_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Where Cinemeta may send a lookup. Newer films, not yet in its cache, answer with a
/// redirect to `cinemeta-live.strem.io`; every other redirect is refused.
fn cinemeta_host(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url
            .host_str()
            .is_some_and(|host| host == "strem.io" || host.ends_with(".strem.io"))
}

/// A Cinemeta meta's trailers, `trailerStreams[].ytId` then the older `trailers[].source`,
/// without repeats.
fn trailer_ids(meta: &Value) -> Vec<String> {
    let meta = meta.get("meta").unwrap_or(meta);
    let streams = meta
        .get("trailerStreams")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|stream| stream.get("ytId").and_then(Value::as_str));
    let legacy = meta
        .get("trailers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|trailer| trailer.get("source").and_then(Value::as_str));
    let mut ids: Vec<String> = Vec::new();
    for id in streams.chain(legacy).filter(|id| is_video_id(id)) {
        if !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
    }
    ids
}

/// The visitor ID in `sw.js_data`: a JSON array after a `)]}'` guard, holding a string that
/// starts `Cg` (a base64 protobuf).
fn visitor_id(text: &str) -> Option<String> {
    let start = text.find('[')?;
    let value: Value = serde_json::from_str(&text[start..]).ok()?;
    fn find(value: &Value) -> Option<&str> {
        match value {
            Value::String(text)
                if text.starts_with("Cg") && text.len() > 20 && text.len() < 1024 =>
            {
                Some(text)
            }
            Value::Array(items) => items.iter().find_map(find),
            _ => None,
        }
    }
    find(&value)
        .filter(|id| {
            id.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"%-_=".contains(&b))
        })
        .map(str::to_owned)
}

/// The player response's master playlist, only from YouTube's manifest host.
fn master_playlist(player: &Value) -> Option<Url> {
    if player
        .pointer("/playabilityStatus/status")
        .and_then(Value::as_str)
        != Some("OK")
    {
        return None;
    }
    let url = Url::parse(player.pointer("/streamingData/hlsManifestUrl")?.as_str()?).ok()?;
    is_manifest(&url).then_some(url)
}

fn is_manifest(url: &Url) -> bool {
    url.scheme() == "https" && url.host_str() == Some("manifest.googlevideo.com")
}

/// One stream of a trailer: its video-only playlist and how wide its picture is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Variant {
    pub url: Url,
    pub width: u32,
}

/// Picks the best video variant from a master playlist: the highest bitrate, H.264 or VP9, no
/// wider than `MAX_STREAM_WIDTH`. YouTube's variants are video only, with audio in separate
/// renditions, so the clip downloads no sound.
fn best_variant(master: &str) -> Option<Variant> {
    let mut best: Option<(u64, Variant)> = None;
    let mut lines = master.lines();
    while let Some(line) = lines.next() {
        let Some(attributes) = line.strip_prefix("#EXT-X-STREAM-INF:") else {
            continue;
        };
        let Some(uri) = lines.next().map(str::trim) else {
            break;
        };
        let Some(wide) = attribute(attributes, "RESOLUTION")
            .and_then(|size| size.split_once('x'))
            .and_then(|(wide, _)| wide.parse::<u32>().ok())
        else {
            continue;
        };
        let Some(bandwidth) =
            attribute(attributes, "BANDWIDTH").and_then(|bits| bits.parse::<u64>().ok())
        else {
            continue;
        };
        let codec = attribute(attributes, "CODECS").and_then(|codecs| codecs.split(',').next());
        let decodable =
            codec.is_some_and(|codec| codec.starts_with("avc1") || codec.starts_with("vp09"));
        let Ok(url) = Url::parse(uri) else {
            continue;
        };
        if decodable
            && wide <= MAX_STREAM_WIDTH
            && is_manifest(&url)
            && best.as_ref().is_none_or(|(most, _)| bandwidth > *most)
        {
            best = Some((bandwidth, Variant { url, width: wide }));
        }
    }
    best.map(|(_, variant)| variant)
}

/// A trailer ready for libmpv. Dropping it ends its downloads, so keep it as long as it plays.
pub struct Trailer {
    /// The stream's playlist from the segment the clip starts in, as a loopback link.
    pub playlist: String,
    pub width: u32,
    _lease: Lease,
}

/// A stream's segments from the one the clip starts in, and the header segment fragmented MP4
/// streams (VP9) start with.
#[derive(Debug, PartialEq)]
struct Cut {
    init: Option<Url>,
    segments: Vec<(f64, Url)>,
}

/// The stream's playlist cut to begin with the segment `START_SHARE` of the way in, so libmpv's
/// first download is the picture it shows. Only a plain playlist of whole segments from
/// YouTube's video servers passes: anything else, such as encryption or byte ranges, is refused
/// rather than handed on.
fn trim(media: &str) -> Option<Cut> {
    let mut init = None;
    let mut segments = Vec::new();
    let mut duration = None;
    let mut ended = false;
    for line in media.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(seconds) = line.strip_prefix("#EXTINF:") {
            let seconds = seconds.split(',').next()?.parse::<f64>().ok()?;
            (seconds.is_finite() && seconds > 0.0).then_some(())?;
            duration = Some(seconds);
        } else if let Some(map) = line.strip_prefix("#EXT-X-MAP:") {
            // Only a whole header file, and only one.
            (init.is_none() && attribute(map, "BYTERANGE").is_none()).then_some(())?;
            let url = Url::parse(attribute(map, "URI")?).ok()?;
            relay::is_video_server(&url).then_some(())?;
            init = Some(url);
        } else if line == "#EXT-X-ENDLIST" {
            ended = true;
        } else if line.starts_with('#') {
            const HEADER: [&str; 6] = [
                "#EXTM3U",
                "#EXT-X-VERSION:",
                "#EXT-X-PLAYLIST-TYPE:VOD",
                "#EXT-X-TARGETDURATION:",
                "#EXT-X-MEDIA-SEQUENCE:",
                "#EXT-X-INDEPENDENT-SEGMENTS",
            ];
            HEADER
                .iter()
                .any(|tag| line.starts_with(tag))
                .then_some(())?;
        } else {
            let url = Url::parse(line).ok()?;
            relay::is_video_server(&url).then_some(())?;
            segments.push((duration.take()?, url));
        }
    }
    (ended && !segments.is_empty()).then_some(())?;
    let total: f64 = segments.iter().map(|(seconds, _)| seconds).sum();
    let target = total * START_SHARE;
    let mut elapsed = 0.0;
    let first = segments
        .iter()
        .position(|(seconds, _)| {
            elapsed += seconds;
            elapsed > target
        })
        .unwrap_or(0);
    Some(Cut {
        init,
        segments: segments.split_off(first),
    })
}

/// An attribute of an HLS tag, unquoted. Quoted values may contain commas.
fn attribute<'a>(attributes: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = attributes;
    while !rest.is_empty() {
        let (key, after) = rest.split_once('=')?;
        let (value, next) = if let Some(quoted) = after.strip_prefix('"') {
            let end = quoted.find('"')?;
            (&quoted[..end], quoted[end + 1..].trim_start_matches(','))
        } else {
            match after.split_once(',') {
                Some((value, next)) => (value, next),
                None => (after, ""),
            }
        };
        if key.trim() == name {
            return Some(value);
        }
        rest = next;
    }
    None
}

/// The latest [`REMEMBERED`] answers, each forgotten after [`PLAYLIST_FOR`].
struct Recent<K, V> {
    /// Each answer, when it arrived, and its place in arrival order.
    entries: HashMap<K, (V, Instant, u64)>,
    arrivals: u64,
}

impl<K, V> Default for Recent<K, V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            arrivals: 0,
        }
    }
}

impl<K: Eq + Hash + Clone, V: Clone> Recent<K, V> {
    fn get<Q>(&self, key: &Q) -> Option<V>
    where
        K: std::borrow::Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.entries
            .get(key)
            .filter(|(_, at, _)| at.elapsed() < PLAYLIST_FOR)
            .map(|(value, _, _)| value.clone())
    }

    fn insert(&mut self, key: K, value: V) {
        self.entries
            .retain(|_, (_, at, _)| at.elapsed() < PLAYLIST_FOR);
        if !self.entries.contains_key(&key) && self.entries.len() >= REMEMBERED {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, (_, _, arrival))| *arrival)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        self.arrivals += 1;
        self.entries
            .insert(key, (value, Instant::now(), self.arrivals));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MASTER: &str = r#"#EXTM3U
#EXT-X-INDEPENDENT-SEGMENTS
#EXT-X-MEDIA:URI="https://manifest.googlevideo.com/api/manifest/hls_playlist/itag/234/a.m3u8",TYPE=AUDIO,GROUP-ID="234"
#EXT-X-STREAM-INF:BANDWIDTH=224299,CODECS="avc1.4D4015,mp4a.40.5",RESOLUTION=426x240,FRAME-RATE=24,AUDIO="233"
https://manifest.googlevideo.com/api/manifest/hls_playlist/itag/229/v240.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=752962,CODECS="avc1.4D401E,mp4a.40.2",RESOLUTION=854x480,FRAME-RATE=24,AUDIO="234"
https://manifest.googlevideo.com/api/manifest/hls_playlist/itag/231/v480.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1043403,CODECS="avc1.4D401F,mp4a.40.2",RESOLUTION=1280x720,FRAME-RATE=24,AUDIO="234"
https://manifest.googlevideo.com/api/manifest/hls_playlist/itag/232/v720.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=338123,CODECS="vp09.00.20.08,mp4a.40.2",RESOLUTION=854x480,FRAME-RATE=24,AUDIO="234"
https://manifest.googlevideo.com/api/manifest/hls_playlist/itag/244/vp9.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1765000,CODECS="vp09.00.40.08,mp4a.40.2",RESOLUTION=1920x1080,FRAME-RATE=24,AUDIO="234"
https://manifest.googlevideo.com/api/manifest/hls_playlist/itag/248/vp9-1080.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3350000,CODECS="avc1.640028,mp4a.40.2",RESOLUTION=1920x1080,FRAME-RATE=24,AUDIO="234"
https://manifest.googlevideo.com/api/manifest/hls_playlist/itag/137/v1080.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=6008533,CODECS="vp09.00.50.08,mp4a.40.2",RESOLUTION=2560x1440,FRAME-RATE=24,AUDIO="234"
https://manifest.googlevideo.com/api/manifest/hls_playlist/itag/271/vp9-1440.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=16460000,CODECS="vp09.00.50.08,mp4a.40.2",RESOLUTION=3840x2160,FRAME-RATE=24,AUDIO="234"
https://manifest.googlevideo.com/api/manifest/hls_playlist/itag/313/vp9-2160.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=9000000,CODECS="av01.0.08M.08",RESOLUTION=1920x1080
https://manifest.googlevideo.com/api/manifest/hls_playlist/itag/399/av1.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=99000000,CODECS="avc1.4D401F",RESOLUTION=640x360
https://evil.example/v360.m3u8
"#;

    fn tail(variant: Option<Variant>) -> Option<String> {
        variant.and_then(|variant| {
            variant
                .url
                .path_segments()?
                .next_back()
                .map(|name| format!("{name}@{}", variant.width))
        })
    }

    #[test]
    fn the_best_stream_is_the_richest_up_to_1080p() {
        // Not 1440p or 4K (more decoding than a 1080p clip shows), AV1 (not decoded) or
        // another host, however rich. Here H.264 1080p outbids VP9 1080p.
        assert_eq!(
            tail(best_variant(MASTER)).as_deref(),
            Some("v1080.m3u8@1920")
        );
        // Without VP9, the same.
        let mut h264 = String::new();
        let mut lines = MASTER.lines();
        while let Some(line) = lines.next() {
            if line.contains("vp09") {
                lines.next();
            } else {
                h264.push_str(&format!("{line}\n"));
            }
        }
        assert_eq!(
            tail(best_variant(&h264)).as_deref(),
            Some("v1080.m3u8@1920")
        );
        assert_eq!(best_variant("#EXTM3U\n"), None);
    }

    const MEDIA: &str = "#EXTM3U
#EXT-X-VERSION:3
#EXT-X-PLAYLIST-TYPE:VOD
#EXT-X-TARGETDURATION:8
#EXTINF:5.0,
https://rr1---sn-a.googlevideo.com/videoplayback/sq/0/x.ts
#EXTINF:5.0,
https://rr1---sn-a.googlevideo.com/videoplayback/sq/1/x.ts
#EXTINF:6.5,
https://rr1---sn-a.googlevideo.com/videoplayback/sq/2/x.ts
#EXTINF:3.5,
https://rr1---sn-a.googlevideo.com/videoplayback/sq/3/x.ts
#EXT-X-ENDLIST
";

    fn segments(cut: &Cut) -> Vec<&str> {
        cut.segments.iter().map(|(_, url)| url.as_str()).collect()
    }

    #[test]
    fn clips_start_with_the_segment_they_show() {
        // 8% of 20 s is 1.6 s, in the first segment.
        let short = trim(MEDIA).unwrap();
        assert_eq!(segments(&short).len(), 4);
        assert_eq!(short.init, None);
        // 8% of 100 s is 8 s, in the second segment (5 to 10 s).
        let long = MEDIA.replace("6.5,", "10.0,").replace("3.5,", "80.0,");
        let long = trim(&long).unwrap();
        assert_eq!(
            segments(&long),
            [
                "https://rr1---sn-a.googlevideo.com/videoplayback/sq/1/x.ts",
                "https://rr1---sn-a.googlevideo.com/videoplayback/sq/2/x.ts",
                "https://rr1---sn-a.googlevideo.com/videoplayback/sq/3/x.ts",
            ]
        );
        assert_eq!(long.segments[0].0, 5.0);
    }

    #[test]
    fn fragmented_streams_keep_their_header() {
        let header = "#EXT-X-MAP:URI=\"https://rr1---sn-a.googlevideo.com/videoplayback/init\"\n";
        let vp9 = MEDIA.replace(
            "#EXTINF:5.0,\nhttps://rr1---sn-a.googlevideo.com/videoplayback/sq/0",
            &format!("{header}#EXTINF:5.0,\nhttps://rr1---sn-a.googlevideo.com/videoplayback/sq/0"),
        );
        let cut = trim(&vp9).unwrap();
        assert_eq!(
            cut.init.as_ref().map(Url::as_str),
            Some("https://rr1---sn-a.googlevideo.com/videoplayback/init")
        );
        let ranged = vp9.replace("/init\"", "/init\",BYTERANGE=\"720@0\"");
        let elsewhere = vp9.replace(
            "rr1---sn-a.googlevideo.com/videoplayback/init",
            "evil.example/init",
        );
        let twice = vp9.replace("#EXT-X-VERSION:3", &format!("#EXT-X-VERSION:3\n{header}"));
        for media in [ranged, elsewhere, twice] {
            assert_eq!(trim(&media), None, "{media}");
        }
    }

    #[test]
    fn only_plain_youtube_playlists_are_trimmed() {
        let elsewhere = MEDIA.replace("rr1---sn-a.googlevideo.com", "evil.example");
        let lookalike = MEDIA.replace("rr1---sn-a.googlevideo.com", "googlevideo.com.evil.example");
        let plain = MEDIA.replace("https://rr1", "http://rr1");
        let local = MEDIA.replace("https://rr1---sn-a.googlevideo.com", "file://");
        let keyed = MEDIA.replace("#EXT-X-VERSION:3", "#EXT-X-KEY:METHOD=AES-128,URI=\"x\"");
        let unfinished = MEDIA.replace("#EXT-X-ENDLIST", "");
        let untimed = MEDIA.replacen("#EXTINF:5.0,", "", 1);
        for media in [
            elsewhere,
            lookalike,
            plain,
            local,
            keyed,
            unfinished,
            untimed,
            String::new(),
        ] {
            assert_eq!(trim(&media), None, "{media}");
        }
    }

    /// The relay serves a clip's playlist under its own path and nothing else.
    #[tokio::test]
    async fn the_relay_serves_only_its_clips() {
        let relay = relay::Relay::start(Class::default()).await.unwrap();
        let cut = trim(MEDIA).unwrap();
        let (link, lease) = relay.add(None, &cut.segments[2..]).unwrap();
        let link = Url::parse(&link).unwrap();
        assert_eq!(link.host_str(), Some("127.0.0.1"));
        let http = reqwest::Client::new();
        let playlist = http.get(link.clone()).send().await.unwrap();
        assert_eq!(playlist.status(), 200);
        assert_eq!(
            playlist.text().await.unwrap(),
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-TARGETDURATION:7\n\
             #EXTINF:6.5,\n0.ts\n#EXTINF:3.5,\n1.ts\n#EXT-X-ENDLIST\n"
        );
        let header = Url::parse("https://rr1---sn-a.googlevideo.com/videoplayback/init").unwrap();
        let (fragmented, _lease) = relay.add(Some(header), &cut.segments[3..]).unwrap();
        let fragmented = Url::parse(&fragmented).unwrap();
        assert!(
            http.get(fragmented)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap()
                .contains(
                    "#EXT-X-VERSION:6\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-TARGETDURATION:4\n\
                 #EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:3.5,\n0.m4s\n"
                )
        );
        let mut other = link.clone();
        other.set_path("/0123456789abcdef0123456789abcdef/index.m3u8");
        let mut missing = link.clone();
        missing.set_path(&link.path().replace("index.m3u8", "9.ts"));
        let mut headless = link.clone();
        headless.set_path(&link.path().replace("index.m3u8", "init.mp4"));
        for url in [other, missing, headless] {
            assert_eq!(http.get(url).send().await.unwrap().status(), 404);
        }
        assert_eq!(http.post(link.clone()).send().await.unwrap().status(), 405);
        drop(lease);
        assert_eq!(http.get(link).send().await.unwrap().status(), 404);
    }

    /// A trailer asked for while a film starts downloads nothing, and giving it up leaves
    /// nothing in line.
    #[tokio::test]
    async fn a_dropped_clip_stops_downloading() {
        let network = crate::net::Network::default();
        let play = network.play();
        let class = network.class(crate::net::Priority::Speculative);
        let relay = relay::Relay::start(class).await.unwrap();
        let cut = trim(MEDIA).unwrap();
        let (_, lease) = relay.add(None, &cut.segments).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(network.load(), (1, 0));
        drop(lease);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(network.load(), (0, 0));
        drop(play);
    }

    #[test]
    fn attributes_read_quoted_commas() {
        let line = r#"BANDWIDTH=1,CODECS="avc1.4D401E,mp4a.40.2",RESOLUTION=854x480"#;
        assert_eq!(attribute(line, "CODECS"), Some("avc1.4D401E,mp4a.40.2"));
        assert_eq!(attribute(line, "RESOLUTION"), Some("854x480"));
        assert_eq!(attribute(line, "AUDIO"), None);
    }

    #[test]
    fn a_meta_without_trailers_gives_none() {
        assert!(trailer_ids(&json!({"meta": {}})).is_empty());
    }

    #[test]
    fn visitor_ids_come_from_the_guarded_array() {
        let text = r#")]}'
[["yt.sw.adr",null,[[["id","ID",null,"2001:db8::1",null,"","","CgtON20zTzlvVXR1SSic4NzXBjIKCgJJRBIEGgAgYQ%3D%3D"]]]]]"#;
        assert_eq!(
            visitor_id(text).as_deref(),
            Some("CgtON20zTzlvVXR1SSic4NzXBjIKCgJJRBIEGgAgYQ%3D%3D")
        );
        assert_eq!(visitor_id(")]}'\n[[\"nothing\"]]"), None);
        assert_eq!(visitor_id("not json"), None);
    }

    #[test]
    fn master_playlists_need_an_ok_answer_from_youtube() {
        let ok = json!({"playabilityStatus": {"status": "OK"}, "streamingData": {"hlsManifestUrl": "https://manifest.googlevideo.com/api/manifest/hls_variant/x"}});
        assert!(master_playlist(&ok).is_some());
        let elsewhere = json!({"playabilityStatus": {"status": "OK"}, "streamingData": {"hlsManifestUrl": "https://evil.example/x"}});
        assert_eq!(master_playlist(&elsewhere), None);
        let walled = json!({"playabilityStatus": {"status": "LOGIN_REQUIRED"}});
        assert_eq!(master_playlist(&walled), None);
    }

    #[test]
    fn only_imdb_ids_are_looked_up() {
        assert!(is_imdb_id("tt1375666"));
        assert!(!is_imdb_id("kitsu:1"));
        assert!(!is_imdb_id("tt12/../x"));
    }

    mod properties {
        use proptest::prelude::*;

        use super::*;

        /// Host names, leaning on the ones that look like Cinemeta's and are not.
        fn host() -> impl Strategy<Value = String> {
            let label = || "[a-z][a-z0-9-]{0,4}[a-z0-9]";
            prop_oneof![
                Just("strem.io".to_owned()),
                label().prop_map(|a| format!("{a}.strem.io")),
                (label(), label()).prop_map(|(a, b)| format!("{a}.{b}.strem.io")),
                label().prop_map(|a| format!("{a}strem.io")),
                label().prop_map(|a| format!("strem.io.{a}.com")),
                label().prop_map(|a| format!("strem.{a}")),
                (label(), label()).prop_map(|(a, b)| format!("{a}.{b}")),
            ]
        }

        /// A listed trailer id and whether it can be a YouTube video.
        fn listed_id() -> impl Strategy<Value = (String, bool)> {
            prop_oneof![
                // A small pool, so the same id turns up again.
                3 => "[aZ_-]{2}".prop_map(|end| (format!("abcdefghi{end}"), true)),
                2 => "[A-Za-z0-9_-]{11}".prop_map(|id| (id, true)),
                1 => "[A-Za-z0-9_-]{0,10}".prop_map(|id| (id, false)),
                1 => "[A-Za-z0-9_-]{12,14}".prop_map(|id| (id, false)),
                1 => "[A-Za-z0-9]{10}[./?&= %]".prop_map(|id| (id, false)),
            ]
        }

        proptest! {
            #![proptest_config(ProptestConfig {
                failure_persistence: None,
                ..ProptestConfig::default()
            })]

            /// Guards a lookup following a redirect off Cinemeta's own hosts (c0b7197f6).
            #[test]
            fn a_redirect_is_followed_only_to_strem_io_over_https(
                scheme in prop::sample::select(vec!["https", "http"]),
                user in prop::sample::select(vec!["", "strem.io@"]),
                host in host(),
                shout in any::<bool>(),
                port in prop::sample::select(vec!["", ":443", ":80", ":8443"]),
                path in prop::sample::select(vec!["/meta", "/strem.io", "/?to=https://strem.io"]),
            ) {
                let written = if shout { host.to_uppercase() } else { host.clone() };
                let url = Url::parse(&format!("{scheme}://{user}{written}{port}{path}")).unwrap();
                let ours = host.split('.').rev().take(2).eq(["io", "strem"]);
                // A scheme's own port is no port at all.
                let default_port = port.is_empty() || (scheme, port) == ("https", ":443");
                prop_assert_eq!(
                    cinemeta_host(&url),
                    scheme == "https" && default_port && ours,
                    "{}", url
                );
            }

            /// Guards an id that is no video reaching the player request, a dead trailer
            /// being tried twice, or the older list outranking the streams (c0b7197f6).
            #[test]
            fn trailer_ids_are_the_listed_videos_once_each_streams_first(
                streams in prop::collection::vec(listed_id(), 0..6),
                legacy in prop::collection::vec(listed_id(), 0..6),
                wrapped in any::<bool>(),
            ) {
                let mut meta = json!({
                    "trailerStreams": streams
                        .iter()
                        .map(|(id, _)| json!({"ytId": id}))
                        .collect::<Vec<_>>(),
                    "trailers": legacy
                        .iter()
                        .map(|(id, _)| json!({"source": id}))
                        .collect::<Vec<_>>(),
                });
                if wrapped {
                    meta = json!({"meta": meta});
                }
                let mut expected: Vec<&str> = Vec::new();
                for (id, video) in streams.iter().chain(&legacy) {
                    if *video && !expected.contains(&id.as_str()) {
                        expected.push(id);
                    }
                }
                prop_assert_eq!(trailer_ids(&meta), expected);
            }
        }
    }

    /// The whole lookup against the live services.
    #[tokio::test]
    #[ignore = "needs the network"]
    async fn a_live_trailer_resolves() {
        let client = TrailerClient::new().unwrap();
        let started = Instant::now();
        let clip = client.clip("movie", "tt1375666").await.unwrap();
        eprintln!("{:?} {}", started.elapsed(), clip.width);
        assert!(clip.width >= 1280 && clip.width <= MAX_STREAM_WIDTH);
        // The first segment comes through the relay, fetched from YouTube.
        let base = Url::parse(&clip.playlist).unwrap();
        let playlist = reqwest::get(base.clone())
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let first = playlist
            .lines()
            .find(|line| line.starts_with("0."))
            .expect("a first segment");
        for file in ["init.mp4", first] {
            let wanted = playlist.contains(file) || file == first;
            if !wanted {
                continue;
            }
            let response = reqwest::get(base.join(file).unwrap()).await.unwrap();
            assert_eq!(response.status(), 200, "{file}");
            assert!(response.bytes().await.unwrap().len() > 500, "{file}");
        }
    }

    #[test]
    fn remembers_only_the_latest_answers() {
        let mut recent = Recent::default();
        for film in 0..REMEMBERED * 3 {
            recent.insert(format!("tt{film}"), film);
        }
        assert_eq!(recent.entries.len(), REMEMBERED);
        assert_eq!(recent.get("tt0"), None);
        let last = REMEMBERED * 3 - 1;
        assert_eq!(recent.get(format!("tt{last}").as_str()), Some(last));
        recent.insert(format!("tt{last}"), 0);
        assert_eq!(recent.entries.len(), REMEMBERED);
    }
}
