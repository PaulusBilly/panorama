//! How often what mpv samples redraws the player. mpv reports the position with every frame and
//! the cache many times a second, paused or not, and most of that changes nothing on screen.
use std::time::{Duration, Instant};

/// The seek bar moves, and an open panel's figures change, at most this often.
const EVERY: Duration = Duration::from_millis(250);

/// What a sample can change on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Look {
    /// The whole second the clock shows.
    pub second: Option<i64>,
    /// Where the played and buffered parts of the seek bar end, in pixels.
    pub bar: [i32; 2],
    /// The controls show.
    pub controls: bool,
    /// A panel shows, which may print any sample.
    pub panel: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Redraw {
    No,
    Now,
    /// The change is held back, and is to be drawn after this long if nothing draws it before.
    In(Duration),
}

/// What the last drawn sample looked like.
#[derive(Debug, Default)]
pub(super) struct Samples(Option<(Look, Instant)>);

impl Samples {
    pub(super) fn drawn(&mut self, look: Look, now: Instant) {
        self.0 = Some((look, now));
    }

    pub(super) fn redraw(&self, look: Look, now: Instant) -> Redraw {
        let Some((last, at)) = self.0 else {
            return Redraw::Now;
        };
        if look.second != last.second {
            return Redraw::Now;
        }
        if !(look.panel || look.controls && look.bar != last.bar) {
            return Redraw::No;
        }
        match EVERY.saturating_sub(now.saturating_duration_since(at)) {
            Duration::ZERO => Redraw::Now,
            left => Redraw::In(left),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOK: Look = Look {
        second: Some(60),
        bar: [100, 300],
        controls: true,
        panel: false,
    };

    #[test]
    fn only_what_shows_redraws_and_the_bar_four_times_a_second() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut samples = Samples::default();
        assert_eq!(samples.redraw(LOOK, start), Redraw::Now);
        samples.drawn(LOOK, start);
        assert_eq!(samples.redraw(LOOK, at(900)), Redraw::No);
        let buffered = Look {
            bar: [100, 301],
            ..LOOK
        };
        assert_eq!(
            samples.redraw(buffered, at(100)),
            Redraw::In(Duration::from_millis(150))
        );
        assert_eq!(samples.redraw(buffered, at(250)), Redraw::Now);
        // The clock never waits.
        let second = Some(61);
        assert_eq!(samples.redraw(Look { second, ..LOOK }, at(10)), Redraw::Now);
        let hidden = Look {
            controls: false,
            ..buffered
        };
        assert_eq!(samples.redraw(hidden, at(250)), Redraw::No);
        let panel = Look {
            panel: true,
            ..LOOK
        };
        assert_eq!(samples.redraw(panel, at(250)), Redraw::Now);
        assert!(matches!(samples.redraw(panel, at(249)), Redraw::In(_)));
    }

    /// Ten minutes paused while the buffer fills: 40 samples a second.
    #[test]
    fn a_paused_film_redraws_no_more_than_its_bar_moves() {
        let start = Instant::now();
        let mut samples = Samples::default();
        samples.drawn(LOOK, start);
        let mut drawn = 0;
        for sample in 0..24_000_u32 {
            let now = start + Duration::from_millis(25) * sample;
            let bar = [100, 300 + (sample / 1_200) as i32];
            let look = Look { bar, ..LOOK };
            if samples.redraw(look, now) == Redraw::Now {
                samples.drawn(look, now);
                drawn += 1;
            }
        }
        assert_eq!(drawn, 19);
    }
}
