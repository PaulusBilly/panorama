use super::model::PlaybackError;
use panorama_core::{
    addons::StreamSource,
    media::{fetch::MediaSource, proxy::HttpTransfer},
    torrent::TorrentSource,
};

/// `PANORAMA_HTTP_TRANSPORT=adaptive` or `=proxy` picks the proxy's upstream transfer for
/// this run, over the setting. Any other value, or none, leaves the setting in charge.
pub fn transfer_from_env() -> Option<HttpTransfer> {
    parse_transfer(std::env::var("PANORAMA_HTTP_TRANSPORT").ok().as_deref())
}

fn parse_transfer(mode: Option<&str>) -> Option<HttpTransfer> {
    match mode.map(|mode| mode.trim().to_ascii_lowercase()).as_deref() {
        Some("adaptive") => Some(HttpTransfer::Adaptive),
        Some("proxy") => Some(HttpTransfer::Chunked),
        _ => None,
    }
}

/// FFmpeg resolves the host and follows later redirects itself. Only opt in for
/// an explicitly trusted media origin, never every source returned by an addon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpRoute {
    Proxy,
    Direct(url::Origin),
}

impl HttpRoute {
    pub fn from_env() -> Self {
        Self::parse(
            std::env::var("PANORAMA_HTTP_TRANSPORT").ok().as_deref(),
            std::env::var("PANORAMA_DIRECT_ORIGIN").ok().as_deref(),
        )
    }

    fn parse(mode: Option<&str>, origin: Option<&str>) -> Self {
        if mode.is_some_and(|s| s.trim().eq_ignore_ascii_case("direct"))
            && let Some(raw) = origin.map(str::trim)
            && let Ok(url) = url::Url::parse(raw)
            && url.scheme() == "https"
            && raw.trim_end_matches('/') == url.origin().ascii_serialization()
        {
            return Self::Direct(url.origin());
        }
        Self::Proxy
    }

    /// Direct playback can't send an addon's required headers, so those sources keep the proxy.
    pub fn permits(&self, source: &MediaSource) -> bool {
        !source.has_headers()
            && matches!(self, Self::Direct(origin) if url::Url::parse(source.as_str())
                .is_ok_and(|url| &url.origin() == origin))
    }
}

#[derive(Debug)]
pub enum ResolvedSource {
    Http(MediaSource),
    Torrent(TorrentSource),
    /// A file shared in a watch party, which only this machine's own party can open.
    Shared(MediaSource),
}

/// What a stream plays from. Reads the core's parsed source: the addon's `sources` arrive
/// there as `announce`, and an HTTP link keeps the request headers its addon requires.
pub fn resolve(stream: &StreamSource) -> Result<ResolvedSource, PlaybackError> {
    use panorama_core::addons::CoreSource as Source;
    let unavailable = |_| PlaybackError::SourceUnavailable;
    match &stream.stream.source {
        Source::Url { url } if url.scheme() == "magnet" => TorrentSource::from_magnet(url.as_str())
            .map(ResolvedSource::Torrent)
            .map_err(unavailable),
        Source::Url { url }
            if url
                .host_str()
                .is_some_and(|host| host.ends_with(".party.invalid")) =>
        {
            MediaSource::new(url.as_str())
                .map(ResolvedSource::Shared)
                .map_err(|_| PlaybackError::SourceUnavailable)
        }
        Source::Url { url } => {
            let headers = stream
                .stream
                .behavior_hints
                .proxy_headers
                .iter()
                .flat_map(|headers| headers.request.iter())
                .map(|(name, value)| (name.as_str(), value.as_str()));
            MediaSource::with_headers(url.as_str(), headers)
                .map(ResolvedSource::Http)
                .map_err(|_| PlaybackError::SourceUnavailable)
        }
        Source::Torrent {
            info_hash,
            file_idx,
            announce,
            file_must_include,
        } => {
            let hash: String = info_hash.iter().map(|byte| format!("{byte:02x}")).collect();
            TorrentSource::from_stream(&hash, file_idx.map(u32::from), announce)
                .map(|source| {
                    ResolvedSource::Torrent(source.with_file_must_include(file_must_include))
                })
                .map_err(unavailable)
        }
        _ => Err(PlaybackError::SourceUnavailable),
    }
}

/// What a source Panorama can't play is, for its row in Sources.
pub fn unsupported_kind(stream: &StreamSource) -> &'static str {
    use panorama_core::addons::CoreSource as Source;
    match &stream.stream.source {
        Source::YouTube { .. } => "A YouTube video",
        Source::Rar { .. }
        | Source::Zip { .. }
        | Source::Zip7 { .. }
        | Source::Tgz { .. }
        | Source::Tar { .. } => "An archive",
        Source::Nzb { .. } => "A Usenet download",
        Source::PlayerFrame { .. } | Source::External { .. } => "A web page",
        Source::Url { .. } | Source::Torrent { .. } => "A link",
    }
}

/// The season and number of the episode playing, so a season pack opens on its file. An
/// episode the addon left unnumbered gives none rather than a guess.
pub(super) fn episode(selection: &super::selection::PlaybackSelection) -> Option<(u32, u32)> {
    selection
        .film
        .episodes
        .iter()
        .find(|episode| episode.numbered && episode.id == selection.video_id)
        .map(|episode| (episode.season, episode.number))
}

pub(super) fn refresh(
    services: &std::sync::Arc<crate::services::Services>,
    selection: &super::selection::PlaybackSelection,
) -> Option<std::sync::Arc<dyn panorama_core::media::fetch::MediaResolver>> {
    use futures::{StreamExt, future::BoxFuture};
    use panorama_core::{addons::StreamsEvent, media::MediaError};
    use std::sync::Arc;

    let addon = selection.groups.get(selection.source.group)?.addon.clone();
    let selected = super::selection::LastSource::of(selection)?;
    let video = selection.video_id.clone();
    let kind = selection.film.kind;
    let services = Arc::downgrade(services);
    Some(Arc::new(
        move |original: MediaSource| -> BoxFuture<'static, Result<MediaSource, MediaError>> {
            let services = services.clone();
            let selected = selected.clone();
            let addon = addon.clone();
            let video = video.clone();
            Box::pin(async move {
                let Some(services) = services.upgrade() else {
                    return Ok(original);
                };
                let (Some(client), Some(session)) = (&services.addons, &services.session) else {
                    return Ok(original);
                };
                let installed = session.lock().await.installed_addons();
                let Some(descriptor) = installed
                    .into_iter()
                    .find(|d| client.addon_key(d).is_ok_and(|key| key == addon))
                else {
                    return Ok(original);
                };
                let recovery = services
                    .network
                    .class(panorama_core::net::Priority::Selected);
                let mut events = client.at(recovery).streams(&[descriptor], kind, &video);
                while let Some(event) = events.next().await {
                    if let StreamsEvent::Groups(groups) = event
                        && let Some(at) = selected.find(&groups)
                        && let panorama_core::addons::StreamState::Ready(streams) =
                            &groups[at.group].state
                        && let Ok(ResolvedSource::Http(fresh)) = resolve(&streams[at.stream])
                    {
                        return Ok(fresh);
                    }
                }
                Ok(original)
            })
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_selects_the_proxy_transfer_only_when_named() {
        assert_eq!(
            parse_transfer(Some(" Adaptive ")),
            Some(HttpTransfer::Adaptive)
        );
        assert_eq!(parse_transfer(Some("proxy")), Some(HttpTransfer::Chunked));
        for other in [None, Some("direct"), Some(""), Some("adaptively")] {
            assert_eq!(parse_transfer(other), None);
        }
        // Adaptive is a proxy transfer, never direct playback.
        let origin = Some("https://media.invalid");
        assert_eq!(HttpRoute::parse(Some("adaptive"), origin), HttpRoute::Proxy);
    }

    #[test]
    fn direct_requires_an_explicit_trusted_origin() {
        let origin = Some("https://media.invalid");
        for mode in [None, Some("proxy"), Some("1"), Some("directly")] {
            assert_eq!(HttpRoute::parse(mode, origin), HttpRoute::Proxy);
        }
        for invalid in [
            None,
            Some("http://media.invalid"),
            Some("https://media.invalid/path"),
            Some("https://user@media.invalid"),
        ] {
            assert_eq!(HttpRoute::parse(Some("direct"), invalid), HttpRoute::Proxy);
        }
        let route = HttpRoute::parse(Some("direct"), origin);
        let permits = |link| route.permits(&MediaSource::new(link).unwrap());
        assert!(permits("https://media.invalid/file.mp4"));
        assert!(!permits("https://media.invalid:9443/file.mp4"));
        assert!(!permits("https://media.invalid.other.invalid/file.mp4"));
    }

    fn stream(value: serde_json::Value) -> StreamSource {
        StreamSource {
            stream: serde_json::from_value(value).unwrap(),
            name: None,
            title: None,
            description: None,
        }
    }

    #[test]
    fn addon_trackers_and_file_hints_reach_the_torrent() {
        let resolved = resolve(&stream(serde_json::json!({
            "infoHash": "dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c",
            "sources": [
                "tracker:udp://tracker.invalid:6969/announce",
                "tracker:https://other.invalid/announce",
                "dht:dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c"
            ],
            "fileMustInclude": ["S01E05"]
        })));
        let Ok(ResolvedSource::Torrent(torrent)) = resolved else {
            panic!("a torrent");
        };
        assert!(format!("{torrent:?}").contains("tracker_count: 2"));
        assert!(torrent.magnet_uri().contains("tracker.invalid"));
    }

    #[test]
    fn a_magnet_url_plays_as_a_torrent() {
        let resolved = resolve(&stream(serde_json::json!({
            "url": "magnet:?xt=urn:btih:dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c&tr=udp%3A%2F%2Ftracker.invalid%3A6969"
        })));
        assert!(matches!(resolved, Ok(ResolvedSource::Torrent(_))));
    }

    #[test]
    fn required_headers_travel_with_the_link_and_keep_it_on_the_proxy() {
        let resolved = resolve(&stream(serde_json::json!({
            "url": "https://media.invalid/video.mp4",
            "behaviorHints": {
                "notWebReady": true,
                "proxyHeaders": {"request": {
                    "Referer": "https://site.invalid/",
                    "User-Agent": "Addon/1.0",
                    "Range": "bytes=0-",
                    "Host": "elsewhere.invalid"
                }}
            }
        })));
        let Ok(ResolvedSource::Http(source)) = resolved else {
            panic!("an HTTP source");
        };
        let mut names: Vec<_> = source
            .headers()
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["referer", "user-agent"]);
        let route = HttpRoute::parse(Some("direct"), Some("https://media.invalid"));
        assert!(!route.permits(&source));
        assert!(!format!("{source:?}").contains("site.invalid"));
    }

    #[test]
    fn all_source_branches_are_redacted() {
        for (value, kind) in [
            (
                serde_json::json!({"url":"https://media.invalid/video.mp4?token=private-token"}),
                1,
            ),
            (
                serde_json::json!({"url":"http://media.invalid/video.mp4?token=private-token"}),
                1,
            ),
            (
                serde_json::json!({"url":"ftp://media.invalid/video.mp4?token=private-token"}),
                0,
            ),
            (
                serde_json::json!({"infoHash":"dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c"}),
                2,
            ),
            (
                serde_json::json!({"infoHash":"dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c","fileIdx":2,"sources":["tracker:https://media.invalid/video.mp4?token=private-token"]}),
                2,
            ),
            (serde_json::json!({"ytId":"video"}), 0),
            (
                serde_json::json!({"url":"https://0000000000000007.party.invalid/file"}),
                3,
            ),
        ] {
            let source = StreamSource {
                stream: serde_json::from_value(value).unwrap(),
                name: None,
                title: None,
                description: None,
            };
            let result = resolve(&source);
            assert_eq!(
                match &result {
                    Ok(ResolvedSource::Http(_)) => 1,
                    Ok(ResolvedSource::Torrent(_)) => 2,
                    Ok(ResolvedSource::Shared(_)) => 3,
                    Err(_) => 0,
                },
                kind
            );
            let debug = format!("{result:?}");
            assert!(!debug.contains("media.invalid"));
            assert!(!debug.contains("private-token"));
        }
    }
}
