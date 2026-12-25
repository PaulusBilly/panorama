use super::model::PlaybackError;
use crate::services::Services;
use futures::{StreamExt, future::BoxFuture};
use panorama_core::{
    addons::{Kind, StreamGroup, StreamSource, StreamState, StreamsEvent},
    media::{
        MediaError,
        fetch::{MediaResolver, MediaSource},
        proxy::MAX_CANDIDATES,
    },
    torrent::TorrentSource,
};
use std::{
    sync::{Arc, Weak},
    time::Duration,
};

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
/// episode the addon left unnumbered gives none rather than a guess. A show whose episode list
/// never arrived still says it in an IMDb episode id, `tt0903747:2:5`.
pub(crate) fn episode(selection: &super::selection::PlaybackSelection) -> Option<(u32, u32)> {
    let episodes = &selection.film.episodes;
    match episodes.iter().find(|ep| ep.id == selection.video_id) {
        Some(episode) => episode.numbered.then_some((episode.season, episode.number)),
        None => numbered_id(&selection.video_id),
    }
}

/// The season and number in an IMDb episode id.
pub(crate) fn numbered_id(video_id: &str) -> Option<(u32, u32)> {
    let mut parts = video_id.strip_prefix("tt")?.split(':');
    let _title = parts.next()?;
    let found = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    parts.next().is_none().then_some(found)
}

/// How long an addon may take to answer when a link ran out. The proxy gives a whole refresh
/// thirty seconds, and the old link deserves another try in what is left.
const LOOKUP_WAIT: Duration = Duration::from_secs(20);

/// Asks the addon the playing source came from for its links anew.
struct Refresh {
    services: Weak<Services>,
    from: StreamGroup,
    playing: StreamSource,
    kind: Kind,
    video: String,
}

impl Refresh {
    /// Every fresh link that may lead to the file, the likeliest first.
    async fn links(&self) -> Vec<MediaSource> {
        let Some(services) = self.services.upgrade() else {
            return vec![];
        };
        let (Some(client), Some(session)) = (&services.addons, &services.session) else {
            return vec![];
        };
        let installed = session.lock().await.installed_addons();
        let Some(descriptor) = installed
            .into_iter()
            .find(|d| client.addon_key(d).is_ok_and(|key| key == self.from.addon))
        else {
            return vec![];
        };
        let recovery = services
            .network
            .class(panorama_core::net::Priority::Selected);
        let mut events = client
            .at(recovery)
            .streams(&[descriptor], self.kind, &self.video);
        while let Some(event) = events.next().await {
            let (StreamsEvent::Groups(groups) | StreamsEvent::Slow(groups)) = event else {
                continue;
            };
            let links: Vec<_> = super::source_match::candidates(&self.from, &self.playing, &groups)
                .into_iter()
                .filter_map(|source| match resolve(source) {
                    Ok(ResolvedSource::Http(link)) => Some(link),
                    _ => None,
                })
                .collect();
            if !links.is_empty() {
                return links;
            }
        }
        vec![]
    }
}

/// Shared so a lookup can outlive the call that asked for it.
struct Refresher(Arc<Refresh>);

impl MediaResolver for Refresher {
    fn resolve(&self, source: MediaSource) -> BoxFuture<'static, Result<MediaSource, MediaError>> {
        let candidates = self.candidates(source.clone());
        Box::pin(async move { Ok(candidates.await?.into_iter().next().unwrap_or(source)) })
    }

    /// The fresh links, then the old one: an addon that doesn't answer, or no longer offers the
    /// file, says nothing about whether the link works again.
    fn candidates(
        &self,
        original: MediaSource,
    ) -> BoxFuture<'static, Result<Vec<MediaSource>, MediaError>> {
        let refresh = self.0.clone();
        Box::pin(async move {
            let found = tokio::time::timeout(LOOKUP_WAIT, refresh.links()).await;
            Ok(with_original(found.unwrap_or_default(), original))
        })
    }
}

/// `links` without repeats, few enough that `original` still gets its turn.
fn with_original(links: Vec<MediaSource>, original: MediaSource) -> Vec<MediaSource> {
    let mut all: Vec<MediaSource> = Vec::new();
    for link in links {
        if all.len() + 1 == MAX_CANDIDATES {
            break;
        }
        if link != original && !all.contains(&link) {
            all.push(link);
        }
    }
    all.push(original);
    all
}

pub(super) fn refresh(
    services: &Arc<Services>,
    selection: &super::selection::PlaybackSelection,
) -> Option<Arc<dyn MediaResolver>> {
    let from = selection.groups.get(selection.source.group)?;
    if (from.addon.as_str()).ends_with(crate::party::copies::LENT_LINK) {
        return Some(Arc::new(crate::party::lent::LentResolver {
            services: Arc::downgrade(services),
            film_id: selection.film.id.clone(),
            video_id: selection.video_id.clone(),
        }));
    }
    Some(Arc::new(Refresher(Arc::new(Refresh {
        services: Arc::downgrade(services),
        // Only which addon it is: its other streams are of no use here.
        from: StreamGroup {
            addon: from.addon.clone(),
            name: from.name.clone(),
            embedded: from.embedded,
            state: StreamState::Ready(vec![]),
        },
        playing: selection.selected()?.clone(),
        kind: selection.film.kind,
        video: selection.video_id.clone(),
    }))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(value: serde_json::Value) -> StreamSource {
        StreamSource {
            stream: serde_json::from_value(value).unwrap(),
            name: None,
            title: None,
            description: None,
        }
    }

    #[test]
    fn the_old_link_is_always_the_last_one_tried() {
        let link = |n: usize| MediaSource::new(&format!("https://cdn.invalid/{n}")).unwrap();
        assert_eq!(with_original(vec![], link(0)), [link(0)]);
        assert_eq!(
            with_original(vec![link(1), link(0), link(1), link(2)], link(0)),
            [link(1), link(2), link(0)]
        );
        let many = with_original((1..20).map(link).collect(), link(0));
        assert_eq!(many.len(), MAX_CANDIDATES);
        assert_eq!(many.last(), Some(&link(0)));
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
    fn required_headers_travel_with_the_link() {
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
