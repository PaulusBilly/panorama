//! When a `--screenshot` capture may be taken: once the window has stopped redrawing by itself.
use gpui::Task;
use std::time::Duration;

/// How long nothing may ask for a frame. Longer than the pauses between the steps a page takes
/// to fill, the longest of which is the 250 ms the fixture addons answer in.
const QUIET: Duration = Duration::from_millis(300);
/// When a window that never stops redrawing is captured anyway, and the least a real video plays.
pub const LIMIT: Duration = Duration::from_millis(1600);
/// The least a live page is given: it fills over the network, whose pauses don't mean it is done.
pub const LIVE: Duration = Duration::from_secs(8);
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

#[derive(Default)]
pub struct Settle {
    last_frames: Option<u8>,
    /// Replaced, and so cancelled, by every frame drawn before it ends.
    pub timer: Option<Task<()>>,
}

impl Settle {
    /// Nothing has drawn for as long as [`Step::Look`] asked.
    pub fn quiet(&mut self) {
        self.last_frames = Some(LAST_FRAMES);
    }

    /// The window drew a frame `at` this long after launch. Never captured before `least` or
    /// until `ready`; `busy` while something is known to be on its way.
    pub fn drawn(&mut self, at: Duration, least: Duration, ready: bool, busy: bool) -> Step {
        self.timer = None;
        if ready && at >= least.max(LIMIT) {
            return Step::Capture;
        }
        if !ready || busy || at < least {
            self.last_frames = None;
            return Step::Draw;
        }
        match &mut self.last_frames {
            None => Step::Look(QUIET.min(LIMIT.saturating_sub(at))),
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

    const NONE: Duration = Duration::ZERO;

    const fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn a_quiet_window_is_captured_after_its_last_frames() {
        let mut settle = Settle::default();
        assert_eq!(settle.drawn(ms(100), NONE, true, false), Step::Look(QUIET));
        settle.quiet();
        for _ in 0..LAST_FRAMES {
            assert_eq!(settle.drawn(ms(400), NONE, true, false), Step::Draw);
        }
        assert_eq!(settle.drawn(ms(450), NONE, true, false), Step::Capture);
    }

    #[test]
    fn work_under_way_starts_the_wait_again() {
        let mut settle = Settle::default();
        settle.quiet();
        assert_eq!(settle.drawn(ms(400), NONE, true, true), Step::Draw);
        assert_eq!(settle.drawn(ms(500), NONE, true, false), Step::Look(QUIET));
    }

    #[test]
    fn a_window_that_never_rests_is_captured_at_the_limit() {
        let mut settle = Settle::default();
        let look = settle.drawn(ms(1500), NONE, true, false);
        assert_eq!(look, Step::Look(ms(100)));
        assert_eq!(settle.drawn(LIMIT, NONE, true, true), Step::Capture);
    }

    #[test]
    fn a_window_that_is_not_ready_keeps_drawing_past_the_limit() {
        let mut settle = Settle::default();
        assert_eq!(settle.drawn(ms(5000), LIMIT, false, false), Step::Draw);
        assert_eq!(settle.drawn(ms(5100), LIMIT, true, false), Step::Capture);
    }

    #[test]
    fn a_live_window_waits_its_whole_time() {
        let mut settle = Settle::default();
        settle.quiet();
        assert_eq!(settle.drawn(ms(7900), LIVE, true, false), Step::Draw);
        assert_eq!(settle.drawn(LIVE, LIVE, true, false), Step::Capture);
    }
}
