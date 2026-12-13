//! Reports panics through one process-wide hook. The hook is always installed and does nothing
//! until reporting is on.
use super::{Reporting, hash};
use std::{
    cell::Cell,
    sync::{
        Mutex, Once, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::ThreadId,
};

static CURRENT: Mutex<Option<Reporting>> = Mutex::new(None);
static MAIN: OnceLock<ThreadId> = OnceLock::new();
static SYNTHETIC: AtomicBool = AtomicBool::new(false);

thread_local! {
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn follow(reporting: &Reporting) {
    *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) = Some(reporting.clone());
}

/// Labels this run's reports as a check of the pipeline.
pub fn mark_synthetic() {
    SYNTHETIC.store(true, Ordering::Release);
}

pub(super) fn synthetic() -> bool {
    SYNTHETIC.load(Ordering::Acquire)
}

/// Call once from the main thread, where a panic ends Panorama: only there does it wait, up to
/// two seconds, for the report to leave.
pub fn watch_panics() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        let _ = MAIN.set(std::thread::current().id());
        let next = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            next(info);
            if BUSY.replace(true) {
                return;
            }
            // Where it happened tells repeats apart here; it isn't sent.
            let place = info.location().map(|l| (l.file(), l.line(), l.column()));
            if let Some(reporting) = CURRENT.try_lock().ok().and_then(|current| current.clone()) {
                let main = MAIN.get() == Some(&std::thread::current().id());
                reporting.panicked(hash(&place), main);
            }
            BUSY.set(false);
        }));
    });
}
