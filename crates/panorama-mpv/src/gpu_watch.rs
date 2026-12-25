//! Notices the graphics driver restarting under a playing film. mpv keeps playing the sound over
//! a black or frozen picture when that happens, and says nothing.
use std::time::{Duration, Instant};

/// A device of our own on the adapter mpv draws with: it is lost when mpv's is.
pub(crate) trait Device: Sized {
    fn open() -> Option<Self>;
    fn lost(&self) -> bool;
}

/// Asking a device whether it is lost costs next to nothing.
const EVERY: Duration = Duration::from_millis(500);
/// A restarting driver has no devices to give for a moment. Reopening before it does would look
/// like a renderer that can't draw here, so the loss is told once a device opens again, or after
/// this long.
const RETURNS: Duration = Duration::from_secs(10);

/// Tells once that the device was lost. The player is then replaced, and its watch with it.
pub(crate) enum GpuWatch<D> {
    /// Nothing draws yet, so starting a film never waits for a device.
    Idle,
    Unopened,
    Watching(D, Instant),
    Lost {
        since: Instant,
        tried: Instant,
    },
    Done,
}

impl<D: Device> GpuWatch<D> {
    /// mpv has somewhere to draw: watch from now, before any frame.
    pub(crate) fn opened(&mut self) {
        if matches!(self, Self::Idle) {
            *self = Self::Unopened;
        }
    }

    /// Asks at once whether a failure just reported is the lost device's doing. If so, [`poll`]
    /// tells of the loss, and the failure says nothing.
    ///
    /// [`poll`]: Self::poll
    pub(crate) fn interrupted(&mut self, now: Instant) -> bool {
        if let Self::Watching(device, _) = self
            && device.lost()
        {
            *self = Self::Lost {
                since: now,
                tried: now,
            };
        }
        matches!(self, Self::Lost { .. })
    }

    /// Whether the device was lost and drawing can start over.
    pub(crate) fn poll(&mut self, now: Instant) -> bool {
        match self {
            Self::Unopened => {
                *self = D::open().map_or(Self::Done, |device| Self::Watching(device, now));
            }
            Self::Watching(device, checked) if now.duration_since(*checked) >= EVERY => {
                *checked = now;
                if device.lost() {
                    *self = Self::Lost {
                        since: now,
                        tried: now,
                    };
                }
            }
            Self::Lost { since, tried } if now.duration_since(*tried) >= EVERY => {
                *tried = now;
                if now.duration_since(*since) >= RETURNS || D::open().is_some() {
                    *self = Self::Done;
                    return true;
                }
            }
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        static AVAILABLE: Cell<bool> = const { Cell::new(true) };
        static LOST: Cell<bool> = const { Cell::new(false) };
    }

    struct Fake;
    impl Device for Fake {
        fn open() -> Option<Self> {
            AVAILABLE.get().then_some(Self)
        }
        fn lost(&self) -> bool {
            LOST.get()
        }
    }

    /// How many half seconds pass before the loss is told, of `polls`.
    fn told(watch: &mut GpuWatch<Fake>, from: Instant, polls: u32) -> Vec<u32> {
        (1..=polls)
            .filter(|n| watch.poll(from + EVERY * *n))
            .collect()
    }

    #[test]
    fn a_lost_device_is_told_once_and_only_when_another_opens() {
        let start = Instant::now();
        let mut watch = GpuWatch::<Fake>::Unopened;
        assert!(!watch.poll(start));
        assert!(told(&mut watch, start, 10).is_empty(), "nothing was lost");
        let lost = start + EVERY * 10;
        LOST.set(true);
        AVAILABLE.set(false);
        assert!(told(&mut watch, lost, 4).is_empty(), "no driver yet");
        AVAILABLE.set(true);
        assert_eq!(told(&mut watch, lost + EVERY * 4, 10), [1]);
    }

    #[test]
    fn a_driver_that_never_returns_is_told_in_the_end() {
        let start = Instant::now();
        let mut watch = GpuWatch::<Fake>::Unopened;
        watch.poll(start);
        LOST.set(true);
        AVAILABLE.set(false);
        assert_eq!(told(&mut watch, start, 60), [21]);
    }

    #[test]
    fn a_loss_is_noticed_from_the_opening_of_the_output() {
        let start = Instant::now();
        let mut watch = GpuWatch::<Fake>::Idle;
        assert!(told(&mut watch, start, 3).is_empty());
        assert!(matches!(watch, GpuWatch::Idle));
        watch.opened();
        watch.poll(start);
        assert!(!watch.interrupted(start), "that failure is mpv's own");
        LOST.set(true);
        AVAILABLE.set(false);
        assert!(
            watch.interrupted(start),
            "asked before the next poll is due"
        );
        AVAILABLE.set(true);
        assert_eq!(told(&mut watch, start, 5), [1]);
    }

    #[test]
    fn a_computer_without_a_device_to_watch_is_left_alone() {
        AVAILABLE.set(false);
        let start = Instant::now();
        let mut watch = GpuWatch::<Fake>::Unopened;
        assert!(told(&mut watch, start, 60).is_empty());
    }
}
