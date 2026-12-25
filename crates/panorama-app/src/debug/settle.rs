//! When a `--screenshot` capture may be taken: once the window has stopped redrawing by itself.
use gpui::Task;
use std::time::Duration;

/// How long nothing may ask for a frame. Longer than the pauses between the steps a page takes
/// to fill, the longest of which is the 250 ms the fixture addons answer in.
const QUIET: Duration = Duration::from_millis(300);
/// When a window that never stops redrawing is captured anyway.
const LIMIT: Duration = Duration::from_millis(1600);
/// Live pages fill over the network, whose pauses say nothing about being done.
const LIVE: Duration = Duration::from_secs(8);
/// Frames drawn once quiet, for what is only laid out from the measurements of the last one.
const LAST_FRAMES: u8 = 3;

#[derive(Debug, PartialEq)]
pub enum Step {
    /// Nothing to wait for.
    Sleep,
    /// Draw another frame.
    Draw,
    /// Leave the window alone, and call [`Settle::quiet`] if it hasn't drawn by then.
    Look(Duration),
    /// This frame may be captured.
    Capture,
}

pub struct Settle {
    live: bool,
    last_frames: Option<u8>,
    /// Replaced, and so cancelled, by every frame drawn before it ends.
    pub timer: Option<Task<()>>,
}

impl Settle {
    pub fn new(live: bool) -> Self {
        Self {
            live,
            last_frames: None,
            timer: None,
        }
    }

    /// Nothing has drawn for as long as [`Step::Look`] asked.
    pub fn quiet(&mut self) {
        self.last_frames = Some(LAST_FRAMES);
    }

    /// The window drew a frame `at` this long after launch. `busy` while something is known to
    /// be on its way.
    pub fn drawn(&mut self, at: Duration, busy: bool) -> Step {
        self.timer = None;
        if at >= if self.live { LIVE } else { LIMIT } {
            return Step::Capture;
        }
        if self.live || busy {
            self.last_frames = None;
            return Step::Draw;
        }
        match &mut self.last_frames {
            None => Step::Look(QUIET.min(LIMIT - at)),
            Some(0) => Step::Capture,
            Some(left) => {
                *left -= 1;
                Step::Draw
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn a_quiet_window_is_captured_after_its_last_frames() {
        let mut settle = Settle::new(false);
        assert_eq!(settle.drawn(ms(100), false), Step::Look(QUIET));
        settle.quiet();
        for _ in 0..LAST_FRAMES {
            assert_eq!(settle.drawn(ms(400), false), Step::Draw);
        }
        assert_eq!(settle.drawn(ms(450), false), Step::Capture);
    }

    #[test]
    fn work_under_way_starts_the_wait_again() {
        let mut settle = Settle::new(false);
        settle.quiet();
        assert_eq!(settle.drawn(ms(400), true), Step::Draw);
        assert_eq!(settle.drawn(ms(500), false), Step::Look(QUIET));
    }

    #[test]
    fn a_window_that_never_rests_is_captured_at_the_limit() {
        let mut settle = Settle::new(false);
        assert_eq!(settle.drawn(ms(1500), false), Step::Look(ms(100)));
        assert_eq!(settle.drawn(LIMIT, true), Step::Capture);
    }

    #[test]
    fn a_live_window_waits_its_whole_time() {
        let mut settle = Settle::new(true);
        settle.quiet();
        assert_eq!(settle.drawn(ms(7900), false), Step::Draw);
        assert_eq!(settle.drawn(LIVE, false), Step::Capture);
    }
}
