//! How much video mpv waits for before it plays, which it also applies after every seek.
//!
//! A stall means the connection is behind, so resuming waits for a real buffer. Opening a film
//! or seeking says nothing of the kind, so the picture comes as soon as a little has arrived.
use panorama_mpv::PlayerEvent;

/// Seconds of video before the first picture, unless the user asked for less.
pub const START_SECONDS: f64 = 1.5;
/// Playing this far counts as under way. mpv reports the picture before its wait ends.
const UNDER_WAY: f64 = 0.25;
/// Moving further than this between two reports is a seek landing, not playing.
const JUMP: f64 = 2.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Stage {
    /// Opening or seeking: no picture from the new position yet.
    #[default]
    Seeking,
    /// The picture is there; the clock may still be held at this time.
    Shown(Option<f64>),
    Playing,
}

#[derive(Debug, Default)]
pub struct Opening(Stage);

impl Opening {
    /// A seek starts over.
    pub fn restart(&mut self) {
        self.0 = Stage::Seeking;
    }

    /// Whether the player still waits only [`START_SECONDS`].
    pub fn starting(&self) -> bool {
        self.0 != Stage::Playing
    }

    /// Whether nothing from the new position has been shown, so measurements may be of the old.
    pub fn seeking(&self) -> bool {
        self.0 == Stage::Seeking
    }

    /// Whether `event` shows the video getting under way.
    pub fn under_way(&mut self, event: &PlayerEvent) -> bool {
        self.0 = match (self.0, event) {
            (Stage::Seeking, PlayerEvent::PlaybackRestart | PlayerEvent::SeekRefused) => {
                Stage::Shown(None)
            }
            (Stage::Shown(None), PlayerEvent::TimePos(Some(time))) => Stage::Shown(Some(*time)),
            // One last report of the position before the seek, or of an earlier seek.
            (Stage::Shown(Some(from)), PlayerEvent::TimePos(Some(time)))
                if *time < from || *time > from + JUMP =>
            {
                Stage::Shown(Some(*time))
            }
            (Stage::Shown(Some(from)), PlayerEvent::TimePos(Some(time)))
                if *time >= from + UNDER_WAY =>
            {
                self.0 = Stage::Playing;
                return true;
            }
            (stage, _) => stage,
        };
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PlayerEvent::{PlaybackRestart, SeekRefused, TimePos};

    fn reports(opening: &mut Opening, events: &[PlayerEvent]) -> Vec<bool> {
        events
            .iter()
            .map(|event| opening.under_way(event))
            .collect()
    }

    #[test]
    fn the_longer_wait_applies_only_once_the_video_moves() {
        let mut opening = Opening::default();
        assert_eq!(
            reports(
                &mut opening,
                &[
                    TimePos(Some(0.0)),
                    TimePos(Some(9.0)),
                    PlaybackRestart,
                    TimePos(Some(60.0)),
                    TimePos(Some(60.0)),
                    TimePos(Some(60.3)),
                    TimePos(Some(61.0)),
                ],
            ),
            [false, false, false, false, false, true, false]
        );
        // The clock runs on at the old position until the seek lands.
        opening.restart();
        assert_eq!(
            reports(
                &mut opening,
                &[
                    TimePos(Some(62.0)),
                    TimePos(Some(63.0)),
                    PlaybackRestart,
                    TimePos(Some(63.1)),
                    TimePos(Some(10.0)),
                    TimePos(Some(10.5)),
                ],
            ),
            [false, false, false, false, false, true]
        );
        // The first of two seeks forward shows its picture after the second was asked for.
        opening.restart();
        assert_eq!(
            reports(
                &mut opening,
                &[
                    PlaybackRestart,
                    TimePos(Some(20.0)),
                    TimePos(Some(120.0)),
                    PlaybackRestart,
                    TimePos(Some(120.0)),
                    TimePos(Some(120.3)),
                ],
            ),
            [false, false, false, false, false, true]
        );
        // A refused seek leaves the video where it was.
        opening.restart();
        assert_eq!(
            reports(
                &mut opening,
                &[SeekRefused, TimePos(Some(11.0)), TimePos(Some(11.5))],
            ),
            [false, false, true]
        );
    }
}
