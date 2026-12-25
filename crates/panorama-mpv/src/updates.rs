//! The way events leave the player: queued for its one receiver, which is then told to look.
use crate::PlayerEvent;
use std::sync::{
    Arc, OnceLock,
    mpsc::{SendError, Sender},
};

type Hook = Box<dyn Fn() + Send + Sync>;

/// Clones share the queue and the hook.
#[derive(Clone)]
pub(crate) struct Updates {
    events: Sender<PlayerEvent>,
    hook: Arc<OnceLock<Hook>>,
}

impl From<Sender<PlayerEvent>> for Updates {
    fn from(events: Sender<PlayerEvent>) -> Self {
        Self {
            events,
            hook: Arc::default(),
        }
    }
}

impl Updates {
    pub(crate) fn send(&self, event: PlayerEvent) -> Result<(), SendError<PlayerEvent>> {
        self.events.send(event)?;
        if let Some(hook) = self.hook.get() {
            hook();
        }
        Ok(())
    }

    /// Calls `hook` after every event from now on, and once for those already queued. Only the
    /// first hook counts.
    pub(crate) fn on_event(&self, hook: Hook) {
        let _ = self.hook.set(hook);
        if let Some(hook) = self.hook.get() {
            hook();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };

    #[test]
    fn every_event_is_told_and_those_queued_earlier_once() {
        let (sender, events) = mpsc::channel();
        let updates = Updates::from(sender);
        let elsewhere = updates.clone();
        updates.send(PlayerEvent::Ready).unwrap();
        let told = Arc::new(AtomicUsize::new(0));
        let count = told.clone();
        updates.on_event(Box::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(told.load(Ordering::SeqCst), 1);
        elsewhere.send(PlayerEvent::Shutdown).unwrap();
        assert_eq!(told.load(Ordering::SeqCst), 2);
        assert_eq!(events.try_iter().count(), 2);
    }
}
