use super::model::PlaybackError;
use panorama_core::{addons::StreamSource, media::fetch::MediaSource, torrent::TorrentSource};

#[derive(Debug)]
pub enum ResolvedSource {
    Http(MediaSource),
    Torrent(TorrentSource),
}

pub fn resolve(stream: &StreamSource) -> Result<ResolvedSource, PlaybackError> {
    let value =
        serde_json::to_value(&stream.stream).map_err(|_| PlaybackError::SourceUnavailable)?;
    if let Some(url) = value.get("url").and_then(|value| value.as_str()) {
        return MediaSource::new(url)
            .map(ResolvedSource::Http)
            .map_err(|_| PlaybackError::SourceUnavailable);
    }
    if let Some(hash) = value.get("infoHash").and_then(|value| value.as_str()) {
        let index = value
            .get("fileIdx")
            .and_then(|value| value.as_u64())
            .map(u32::try_from)
            .transpose()
            .map_err(|_| PlaybackError::SourceUnavailable)?;
        let sources = value
            .get("sources")
            .and_then(|value| value.as_array())
            .into_iter()
            .flatten()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        return TorrentSource::from_stream(hash, index, &sources)
            .map(ResolvedSource::Torrent)
            .map_err(|_| PlaybackError::SourceUnavailable);
    }
    Err(PlaybackError::SourceUnavailable)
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
                let mut events = client.streams(&[descriptor], kind, &video);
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
