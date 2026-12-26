//! The player's copy of what the playback host reports.
//!
//! The host's events are the only thing that changes what plays: outside this file it reads as a
//! [`PlaybackModel`] and cannot be written. What the viewer just asked for and the host has yet to
//! confirm is kept beside it, so a press shows at once and never outlives the host's answer.
use crate::playback::model::{HostEvent, PlaybackModel, Track};
use panorama_mpv::PlayerEvent;
use std::{borrow::Cow, ops::Deref};

/// A value sent to the host, and how many of its echoes are still to come. A thumb dragged past
/// several values must not jump back to an earlier one as each is confirmed.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sent<T> {
    value: T,
    echoes: u32,
}

impl<T> Sent<T> {
    fn next(before: Option<Self>, value: T) -> Option<Self> {
        let echoes = before.map_or(0, |sent| sent.echoes).saturating_add(1);
        Some(Self { value, echoes })
    }

    fn confirmed(self) -> Option<Self> {
        let echoes = self.echoes.checked_sub(1).filter(|left| *left > 0)?;
        Some(Self { echoes, ..self })
    }
}

/// What the viewer asked for and the host has not confirmed.
#[derive(Debug, Default)]
struct Pending {
    volume: Option<Sent<u8>>,
    muted: Option<Sent<bool>>,
    audio: Option<i64>,
    /// `Some(None)` turns subtitles off.
    subtitle: Option<Option<i64>>,
    /// The cue showing belongs to the subtitle track just left; mpv sends the next one.
    old_cue: bool,
}

pub(super) struct Mirror {
    host: PlaybackModel,
    pending: Pending,
}

impl Deref for Mirror {
    type Target = PlaybackModel;

    /// What the host last reported, without anything pending.
    fn deref(&self) -> &PlaybackModel {
        &self.host
    }
}

impl Mirror {
    pub(super) fn new(host: PlaybackModel) -> Self {
        Self {
            host,
            pending: Pending::default(),
        }
    }

    /// Takes an event of the host, or one the player stands in for while the host has nothing to
    /// play, such as a film whose sources are still being looked up.
    pub(super) fn apply(&mut self, event: HostEvent) {
        let pending = &mut self.pending;
        match &event {
            HostEvent::Volume(_) => pending.volume = pending.volume.and_then(Sent::confirmed),
            HostEvent::Muted(_) => pending.muted = pending.muted.and_then(Sent::confirmed),
            // mpv sends its tracks again whenever a selection moves.
            HostEvent::Mpv(PlayerEvent::TrackList(_)) => {
                pending.audio = None;
                pending.subtitle = None;
            }
            HostEvent::Mpv(PlayerEvent::SubText(_)) => pending.old_cue = false,
            // A command that fails is not echoed, and another source starts over.
            HostEvent::Failed(_) => {
                *pending = Pending {
                    old_cue: pending.old_cue,
                    ..Pending::default()
                };
            }
            HostEvent::Resolving | HostEvent::Closed | HostEvent::SourceChanged(_) => {
                *pending = Pending::default();
            }
            _ => {}
        }
        self.host.apply(event);
    }

    /// The film's name, which the host is told and never reports.
    pub(super) fn rename(&mut self, title: &str) {
        title.clone_into(&mut self.host.title);
    }

    pub(super) fn ask_volume(&mut self, volume: u8) {
        self.pending.volume = Sent::next(self.pending.volume, volume);
    }

    pub(super) fn ask_muted(&mut self, muted: bool) {
        self.pending.muted = Sent::next(self.pending.muted, muted);
    }

    pub(super) fn ask_audio(&mut self, id: i64) {
        self.pending.audio = Some(id);
    }

    pub(super) fn ask_subtitle(&mut self, id: Option<i64>) {
        // mpv sends no cue again for the track that shows already.
        let shown = self
            .shown_subtitles()
            .iter()
            .any(|track| track.selected && Some(track.id) == id);
        self.pending.subtitle = Some(id);
        self.pending.old_cue |= !shown;
    }

    /// The volume to show and to step from.
    pub(super) fn shown_volume(&self) -> u8 {
        self.pending
            .volume
            .map_or(self.host.volume, |sent| sent.value)
    }

    pub(super) fn shown_muted(&self) -> bool {
        self.pending
            .muted
            .map_or(self.host.muted, |sent| sent.value)
    }

    /// The audio tracks, with the one just chosen selected.
    pub(super) fn shown_audio(&self) -> Cow<'_, [Track]> {
        selecting(&self.host.audio, self.pending.audio.map(Some))
    }

    /// The subtitle tracks, with the one just chosen selected, or none once turned off.
    pub(super) fn shown_subtitles(&self) -> Cow<'_, [Track]> {
        selecting(&self.host.subtitles, self.pending.subtitle)
    }

    pub(super) fn shown_cue(&self) -> Option<&str> {
        self.host.cue.as_deref().filter(|_| !self.pending.old_cue)
    }
}

fn selecting(tracks: &[Track], chosen: Option<Option<i64>>) -> Cow<'_, [Track]> {
    let Some(chosen) = chosen else {
        return Cow::Borrowed(tracks);
    };
    let mut tracks = tracks.to_vec();
    for track in &mut tracks {
        track.selected = Some(track.id) == chosen;
    }
    Cow::Owned(tracks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::{model::PlaybackError, selection::SourceRef};
    use panorama_mpv::TrackKind;

    fn mirror() -> Mirror {
        let mut mirror = Mirror::new(PlaybackModel::new("Film".into(), SourceRef::default()));
        mirror.apply(HostEvent::Loading);
        mirror.apply(tracks(1, Some(3)));
        mirror
    }

    /// Audio tracks 1 and 2 and subtitle tracks 3 and 4, with these selected.
    fn tracks(audio: i64, subtitle: Option<i64>) -> HostEvent {
        let track = |id, kind, selected| panorama_mpv::Track {
            id,
            kind,
            title: None,
            lang: Some("eng".into()),
            codec: None,
            default: false,
            forced: false,
            external: false,
            source: None,
            dolby_vision_profile: None,
            hearing_impaired: false,
            selected,
        };
        HostEvent::Mpv(PlayerEvent::TrackList(vec![
            track(1, TrackKind::Audio, audio == 1),
            track(2, TrackKind::Audio, audio == 2),
            track(3, TrackKind::Subtitle, subtitle == Some(3)),
            track(4, TrackKind::Subtitle, subtitle == Some(4)),
        ]))
    }

    fn selected(tracks: &[Track]) -> Option<i64> {
        tracks
            .iter()
            .find(|track| track.selected)
            .map(|track| track.id)
    }

    #[test]
    fn a_press_shows_at_once_and_leaves_the_hosts_word_alone() {
        let mut mirror = mirror();
        mirror.ask_volume(40);
        mirror.ask_muted(true);
        mirror.ask_audio(2);
        mirror.ask_subtitle(Some(4));
        assert_eq!((mirror.shown_volume(), mirror.shown_muted()), (40, true));
        assert_eq!(selected(&mirror.shown_audio()), Some(2));
        assert_eq!(selected(&mirror.shown_subtitles()), Some(4));
        assert_eq!((mirror.volume, mirror.muted), (100, false));
        assert_eq!(selected(&mirror.audio), Some(1));
        assert_eq!(selected(&mirror.subtitles), Some(3));
        mirror.ask_subtitle(None);
        assert_eq!(selected(&mirror.shown_subtitles()), None);
    }

    #[test]
    fn echoes_of_earlier_steps_never_move_a_dragged_volume_back() {
        let mut mirror = mirror();
        for volume in [50, 60, 50] {
            mirror.ask_volume(volume);
        }
        for echo in [50, 60, 50] {
            mirror.apply(HostEvent::Volume(echo));
            assert_eq!(mirror.shown_volume(), 50);
        }
        // Everything is confirmed, so the host's next word counts by itself.
        mirror.apply(HostEvent::Volume(70));
        assert_eq!(mirror.shown_volume(), 70);
    }

    #[test]
    fn the_hosts_track_list_settles_a_choice_whichever_way_it_went() {
        let mut mirror = mirror();
        mirror.ask_audio(2);
        mirror.ask_subtitle(Some(4));
        mirror.apply(tracks(2, Some(3)));
        assert_eq!(selected(&mirror.shown_audio()), Some(2));
        assert_eq!(selected(&mirror.shown_subtitles()), Some(3), "refused");
    }

    #[test]
    fn a_failure_or_another_source_drops_what_was_pending() {
        for event in [
            HostEvent::Failed(PlaybackError::Network),
            HostEvent::SourceChanged(SourceRef::default()),
            HostEvent::Resolving,
            HostEvent::Closed,
        ] {
            let mut mirror = mirror();
            mirror.ask_volume(10);
            mirror.ask_muted(true);
            mirror.apply(event);
            assert_eq!((mirror.shown_volume(), mirror.shown_muted()), (100, false));
        }
    }

    #[test]
    fn the_cue_of_the_track_just_left_is_gone_until_the_next_one() {
        let cue = |text: &str| HostEvent::Mpv(PlayerEvent::SubText(Some(text.into())));
        let mut mirror = mirror();
        mirror.apply(cue("Hello."));
        assert_eq!(mirror.shown_cue(), Some("Hello."));
        mirror.ask_subtitle(Some(3));
        assert_eq!(mirror.shown_cue(), Some("Hello."), "the same track");
        mirror.ask_subtitle(Some(4));
        assert_eq!(mirror.shown_cue(), None);
        mirror.apply(tracks(1, Some(4)));
        assert_eq!(mirror.shown_cue(), None, "the list says nothing of the cue");
        mirror.apply(cue("Halo."));
        assert_eq!(mirror.shown_cue(), Some("Halo."));
    }
}
