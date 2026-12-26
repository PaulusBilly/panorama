//! Notices a play whose picture never arrives, and picks the one thing to change about how it
//! is drawn. The renderer and the hardware decoder are changed one at a time, so whichever
//! still works stays in use.
use crate::performance::Renderer;
use panorama_mpv::{EndReason, MpvError, PlayerEvent, TrackKind};
use std::time::Duration;
use tokio::time::Instant;

/// How a player draws, as far as a failure can change it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setup {
    pub renderer: Renderer,
    pub hardware: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// mpv had nowhere to draw.
    Renderer,
    /// mpv could draw, but nothing could decode the video.
    Decoder,
    /// There is plenty to decode and still no first frame: the hardware decoder, or else the
    /// renderer, hangs.
    Stuck,
    /// The graphics driver restarted. Nothing about how the film is drawn was at fault.
    DeviceLost,
}

/// Changes this play has made to how it is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recovery {
    pub renderer: Option<Renderer>,
    pub software: bool,
    /// Software decoding stands in for a hardware decoder that showed nothing at all, rather
    /// than for one that couldn't read this film.
    pub hung: bool,
    /// A picture was up when the trouble came, so what drew it does work on this computer.
    pub drew: bool,
    tries: u8,
}

impl Recovery {
    const MAX: u8 = 2;

    /// The next change to try after `setup` failed; `None` when none is left.
    pub fn after(self, trouble: Trouble, setup: Setup) -> Option<Self> {
        if trouble == Trouble::DeviceLost {
            return Some(self);
        }
        if self.tries >= Self::MAX {
            return None;
        }
        let tries = self.tries + 1;
        let swapped = Some(setup.renderer.other());
        match trouble {
            Trouble::Renderer if self.renderer.is_none() => Some(Self {
                renderer: swapped,
                tries,
                ..self
            }),
            Trouble::Decoder | Trouble::Stuck if setup.hardware && !self.software => Some(Self {
                software: true,
                hung: trouble == Trouble::Stuck,
                tries,
                ..self
            }),
            // Software decoding didn't help, so the hardware decoder wasn't at fault.
            Trouble::Stuck if self.renderer.is_none() => Some(Self {
                renderer: swapped,
                software: false,
                hung: false,
                tries,
                ..self
            }),
            Trouble::Renderer | Trouble::Decoder | Trouble::Stuck | Trouble::DeviceLost => None,
        }
    }

    pub fn apply(self, setup: Setup) -> Setup {
        Setup {
            renderer: self.renderer.unwrap_or(setup.renderer),
            hardware: setup.hardware && !self.software,
        }
    }
}

/// Follows one player until its first picture.
#[derive(Debug, Default)]
pub struct Watch {
    /// The file has video, and whether mpv is playing it.
    video: Option<bool>,
    /// mpv has had somewhere to draw.
    output: bool,
    started: bool,
    shown: bool,
    lost_since: Option<Instant>,
    waiting: bool,
    fed_since: Option<Instant>,
}

impl Watch {
    /// mpv lists its tracks again as it opens them, so a deselected video is given this long.
    const LOST: Duration = Duration::from_secs(2);
    /// Longer than a slow computer takes to seek to a resume point and decode one frame.
    const STUCK: Duration = Duration::from_secs(12);
    const FED_SECONDS: f64 = 5.0;

    /// Returns trouble that `event` alone proves.
    pub fn observe(&mut self, event: &PlayerEvent, now: Instant) -> Option<Trouble> {
        match event {
            PlayerEvent::TrackList(tracks) => {
                let mut video = tracks.iter().filter(|track| track.kind == TrackKind::Video);
                // The list empties as a file closes, which says nothing about its video.
                if let Some(first) = video.next() {
                    self.video = Some(first.selected || video.any(|track| track.selected));
                }
            }
            PlayerEvent::VideoOutput(output) => self.output |= output.is_some(),
            PlayerEvent::PlaybackRestart => self.started = true,
            PlayerEvent::DeviceLost => return Some(Trouble::DeviceLost),
            PlayerEvent::PausedForCache(waiting) => {
                self.waiting = *waiting;
                self.fed_since = None;
            }
            PlayerEvent::DemuxerCacheState(cache) => {
                let fed = cache
                    .buffered_seconds
                    .is_some_and(|seconds| seconds >= Self::FED_SECONDS);
                self.fed_since = if fed && !self.waiting {
                    self.fed_since.or(Some(now))
                } else {
                    None
                };
            }
            PlayerEvent::Error(error)
            | PlayerEvent::EndFile {
                reason: EndReason::Error(error),
                ..
            } => {
                return match error {
                    MpvError::VideoOutput => Some(Trouble::Renderer),
                    // With no sound to play on, mpv gives the file up.
                    MpvError::NothingToPlay if !self.shown => self.lost(),
                    _ => None,
                };
            }
            _ => {}
        }
        self.shown |= self.started && self.video == Some(true);
        None
    }

    /// The video mpv gave up on, by whether it ever had somewhere to draw.
    fn lost(&self) -> Option<Trouble> {
        (self.video == Some(false)).then_some(if self.output {
            Trouble::Decoder
        } else {
            Trouble::Renderer
        })
    }

    /// Trouble that only time shows.
    pub fn check(&mut self, now: Instant) -> Option<Trouble> {
        if self.shown {
            return None;
        }
        if self.started
            && let Some(lost) = self.lost()
        {
            let since = *self.lost_since.get_or_insert(now);
            return (now.duration_since(since) >= Self::LOST).then_some(lost);
        }
        self.lost_since = None;
        (!self.started
            && self.video == Some(true)
            && self
                .fed_since
                .is_some_and(|since| now.duration_since(since) >= Self::STUCK))
        .then_some(Trouble::Stuck)
    }

    /// A picture is up, drawn by this player's renderer.
    pub fn drawn(&self) -> bool {
        self.shown && self.output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use panorama_mpv::{CacheState, Track};

    const NEXT: Setup = Setup {
        renderer: Renderer::GpuNext,
        hardware: true,
    };

    fn tracks(selected: bool) -> PlayerEvent {
        PlayerEvent::TrackList(vec![Track {
            id: 1,
            kind: TrackKind::Video,
            title: None,
            lang: None,
            codec: None,
            default: false,
            forced: false,
            external: false,
            source: None,
            dolby_vision_profile: None,
            hearing_impaired: false,
            selected,
        }])
    }

    fn fed() -> PlayerEvent {
        PlayerEvent::DemuxerCacheState(CacheState {
            buffered_seconds: Some(20.0),
            ..Default::default()
        })
    }

    #[test]
    fn a_failed_renderer_is_replaced_and_hardware_decoding_kept() {
        let first = Recovery::default()
            .after(Trouble::Renderer, NEXT)
            .expect("another renderer");
        assert_eq!(
            first.apply(NEXT),
            Setup {
                renderer: Renderer::Gpu,
                hardware: true
            }
        );
        assert_eq!(first.after(Trouble::Renderer, first.apply(NEXT)), None);
    }

    #[test]
    fn a_stuck_decoder_is_replaced_before_the_renderer() {
        let software = Recovery::default().after(Trouble::Stuck, NEXT).unwrap();
        assert_eq!(
            software.apply(NEXT),
            Setup {
                renderer: Renderer::GpuNext,
                hardware: false
            }
        );
        let renderer = software
            .after(Trouble::Stuck, software.apply(NEXT))
            .unwrap();
        assert_eq!(
            renderer.apply(NEXT),
            Setup {
                renderer: Renderer::Gpu,
                hardware: true
            }
        );
        assert_eq!(renderer.after(Trouble::Stuck, NEXT), None);
        // Hardware decoding is already off, so only the renderer is left to change.
        let software_only = Setup {
            hardware: false,
            ..NEXT
        };
        assert_eq!(
            Recovery::default()
                .after(Trouble::Stuck, software_only)
                .unwrap()
                .apply(software_only),
            Setup {
                renderer: Renderer::Gpu,
                hardware: false
            }
        );
    }

    #[test]
    fn decoder_failure_retries_in_software_once_without_switching_renderer() {
        let initial = Recovery::default();
        let retry = initial.after(Trouble::Decoder, NEXT).unwrap();
        let software = retry.apply(NEXT);
        assert_eq!(
            software,
            Setup {
                hardware: false,
                ..NEXT
            }
        );
        assert_eq!(retry.after(Trouble::Decoder, software), None);
        assert_eq!(initial.after(Trouble::Decoder, software), None);
        let changed = initial.after(Trouble::Renderer, NEXT).unwrap();
        let setup = changed.apply(NEXT);
        let last = changed.after(Trouble::Decoder, setup).unwrap();
        assert_eq!(
            last.apply(setup),
            Setup {
                hardware: false,
                ..setup
            }
        );
        assert_eq!(last.after(Trouble::Renderer, setup), None);
    }

    #[test]
    fn a_decoder_that_hangs_under_the_other_renderer_still_gives_way_to_software() {
        let swapped = Recovery::default().after(Trouble::Renderer, NEXT).unwrap();
        let setup = swapped.apply(NEXT);
        let software = swapped.after(Trouble::Stuck, setup).unwrap();
        assert_eq!(
            software.apply(setup),
            Setup {
                hardware: false,
                ..setup
            }
        );
        // Without a hardware decoder to blame, the renderer isn't swapped back.
        let setup = Setup {
            hardware: false,
            ..setup
        };
        assert_eq!(swapped.after(Trouble::Stuck, setup), None);
    }

    #[test]
    fn a_lost_device_changes_nothing_about_how_the_film_is_drawn() {
        let now = Instant::now();
        assert_eq!(
            Watch::default().observe(&PlayerEvent::DeviceLost, now),
            Some(Trouble::DeviceLost)
        );
        let mut recovery = Recovery::default();
        for _ in 0..2 {
            recovery = recovery.after(Trouble::Stuck, NEXT).unwrap();
        }
        // Every other change is used up, and the ones made are kept.
        assert_eq!(recovery.after(Trouble::Stuck, NEXT), None);
        assert_eq!(recovery.after(Trouble::DeviceLost, NEXT), Some(recovery));
    }

    #[test]
    fn only_a_decoder_that_showed_nothing_counts_as_hung() {
        let start = Recovery::default();
        assert!(start.after(Trouble::Stuck, NEXT).unwrap().hung);
        assert!(!start.after(Trouble::Decoder, NEXT).unwrap().hung);
    }

    #[test]
    fn video_dropped_while_sound_plays_on_is_told_apart_by_its_output() {
        for (output, expected) in [
            (None, Trouble::Renderer),
            (Some("gpu-next".to_owned()), Trouble::Decoder),
        ] {
            let start = Instant::now();
            let mut watch = Watch::default();
            watch.observe(&PlayerEvent::VideoOutput(output), start);
            watch.observe(&tracks(false), start);
            watch.observe(&PlayerEvent::PlaybackRestart, start);
            assert_eq!(watch.check(start), None);
            assert_eq!(watch.check(start + Watch::LOST), Some(expected));
            assert!(!watch.drawn());
        }
    }

    #[test]
    fn a_silent_file_without_a_renderer_is_not_a_file_without_video() {
        let now = Instant::now();
        let end = PlayerEvent::EndFile {
            reason: EndReason::Error(MpvError::NothingToPlay),
            playlist_entry_id: 1,
        };
        assert_eq!(Watch::default().observe(&end, now), None);
        let mut watch = Watch::default();
        watch.observe(&tracks(false), now);
        watch.observe(&PlayerEvent::TrackList(vec![]), now);
        assert_eq!(watch.observe(&end, now), Some(Trouble::Renderer));
    }

    #[test]
    fn only_a_player_with_data_and_no_picture_is_stuck() {
        let start = Instant::now();
        let later = start + Watch::STUCK;
        let mut watch = Watch::default();
        watch.observe(&tracks(true), start);
        assert_eq!(watch.check(later), None, "still loading");
        watch.observe(&fed(), start);
        assert_eq!(
            watch.check(later - Duration::from_secs(1)),
            None,
            "give it time"
        );
        assert_eq!(watch.check(later), Some(Trouble::Stuck));
        watch.observe(&PlayerEvent::PlaybackRestart, later);
        assert_eq!(watch.check(later), None);
    }
}
