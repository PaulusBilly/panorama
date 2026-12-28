//! Opens the source Play would start with before anyone presses it, so the wait for its host
//! falls while a film page is read or an episode ends. One link and its first few MB at a time.
use super::{
    host::{Command, PlaybackHost},
    launch::Pick,
    selection::{SAVED_GROUP, SourceRef, ready},
    source::{ResolvedSource, resolve},
};
use crate::{app_state::AppState, party::copies::is_party_only, performance::Hover};
use futures::StreamExt;
use gpui::Context;
use panorama_core::{
    addons::{FilmDetails, StreamGroup, StreamState, StreamsEvent},
    media::fetch::MediaSource,
};
use std::{sync::Arc, time::Duration};

/// How long a film page stays on one source before that is opened. Someone passing through asks
/// the provider for nothing.
pub const DWELL: Duration = Duration::from_secs(1);

/// The link behind `at`, when asking for it before Play is harmless. The provider must be known
/// to have the file: asking for one it doesn't have makes it start a download on the account.
/// Torrents and copies that came with a party are never opened ahead.
pub fn link(groups: &[StreamGroup], at: SourceRef) -> Option<MediaSource> {
    let group = groups.get(at.group)?;
    let StreamState::Ready(streams) = &group.state else {
        return None;
    };
    let source = streams.get(at.stream)?;
    let held = group.name == SAVED_GROUP || ready(source) == Some(true);
    if !held || is_party_only(group.addon.as_str()) {
        return None;
    }
    match resolve(source) {
        Ok(ResolvedSource::Http(link)) => Some(link),
        _ => None,
    }
}

impl AppState {
    /// Whether anything is opened ahead of Play. Not in a party: everyone in it may share one
    /// account's limits, and each guest would open the film at once.
    fn may_preload(&self) -> bool {
        self.party.live.is_none()
            && self.services.as_ref().is_some_and(|services| {
                services.addons.is_some() && services.performance.decision().hover() != Hover::Off
            })
    }

    /// Opens `source` for the play that is likely next, which takes it over.
    pub fn preload(&mut self, source: MediaSource, resuming: bool) {
        if !self.may_preload() {
            return;
        }
        let Some(services) = self.services.clone() else {
            return;
        };
        self.playback
            .host
            .get_or_insert_with(|| PlaybackHost::new(services, None, None))
            .send(Command::Preload { source, resuming });
    }

    /// Calls off what has yet to be opened.
    pub fn cancel_preload(&mut self) {
        self.sources.preload = None;
        if let Some(host) = &self.playback.host {
            host.send(Command::CancelPreload);
        }
    }

    /// Follows the lookup of the episode after the one playing, and opens what `pick` makes of
    /// it as [`AppState::launch`] will.
    pub fn preload_episode(
        &mut self,
        film: &FilmDetails,
        video_id: &str,
        pick: Pick,
        cx: &mut Context<Self>,
    ) {
        let Some(services) = self.services.clone().filter(|_| self.may_preload()) else {
            return;
        };
        let last = services.last_source(video_id);
        let pick = pick.or_habit(&services, &film.id, video_id, last.as_ref());
        let seconds =
            crate::film_display::seconds(film.runtime.as_deref(), &film.episodes, video_id);
        let Some(mut events) = self.follow_sources(film.kind, video_id, cx) else {
            return;
        };
        self.sources.preload = Some(cx.spawn(async move |state, cx| {
            let mut groups: Arc<Vec<StreamGroup>> = Arc::default();
            let mut early = None;
            while early.is_none()
                && let Some(event) = events.next().await
            {
                let late = matches!(event, StreamsEvent::Slow(_));
                let (StreamsEvent::Groups(found) | StreamsEvent::Slow(found)) = event else {
                    continue;
                };
                groups = found;
                early = state
                    .read_with(cx, |state, _| {
                        let (last, taste) = (last.as_ref(), state.taste(seconds));
                        // Play doesn't wait for late addons either.
                        pick.early(&groups, last, &taste).or_else(|| {
                            late.then(|| pick.after_wait(&groups, last, &taste))
                                .flatten()
                        })
                    })
                    .ok()
                    .flatten();
            }
            let _ = state.update(cx, |state, _| {
                let at = early.or_else(|| pick.last(&groups, last.as_ref(), &state.taste(seconds)));
                if let Some(source) = at.and_then(|at| link(&groups, at)) {
                    state.preload(source, false);
                }
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use panorama_core::addons::StreamSource;

    fn group(addon: &str, name: &str, label: &str, stream: serde_json::Value) -> StreamGroup {
        StreamGroup {
            addon: serde_json::from_value(addon.into()).unwrap(),
            name: name.into(),
            embedded: false,
            state: StreamState::Ready(vec![StreamSource {
                stream: serde_json::from_value(stream).unwrap(),
                name: Some(label.into()),
                title: None,
                description: None,
            }]),
        }
    }

    #[test]
    fn only_a_link_the_provider_already_has_is_opened_ahead() {
        let url = || serde_json::json!({ "url": "https://debrid.example/film" });
        let torrent = serde_json::json!({ "infoHash": "00".repeat(20) });
        let lent = format!("addon{}", crate::party::copies::LENT_LINK);
        for (addon, name, label, stream, opens) in [
            ("addon", "AIOStreams", "[TB⚡] 4K", url(), true),
            // Asking would start a download on the account.
            ("addon", "AIOStreams", "[TB⏳] 4K", url(), false),
            ("addon", "Unmarked", "4K", url(), false),
            ("addon", SAVED_GROUP, "4K", url(), true),
            ("addon", "Torrents", "4K", torrent, false),
            (
                lent.as_str(),
                "Host's link (lent)",
                "[TB⚡] 4K",
                url(),
                false,
            ),
        ] {
            let groups = [group(addon, name, label, stream)];
            let found = link(&groups, SourceRef::default());
            assert_eq!(found.is_some(), opens, "{name} {label}");
        }
        assert!(link(&[], SourceRef::default()).is_none());
    }
}
