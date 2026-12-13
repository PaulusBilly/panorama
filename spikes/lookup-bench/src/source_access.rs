//! Drives the included lookup state from outside its module.
use super::*;
use crate::cache::{Follow, Lookups, Shared};

#[derive(Default)]
pub struct Current(SourceLookups);

impl Lookups for Current {
    const NAME: &'static str = "current";

    fn ensure(
        &mut self,
        key: &LookupKey,
        again: bool,
        ttl: Duration,
        kept: bool,
        start: impl FnOnce(u64) -> Task<()>,
    ) -> bool {
        self.0
            .ensure(key.clone(), again, ttl, kept, Instant::now(), start)
    }

    fn apply(&mut self, key: &LookupKey, token: u64, event: StreamsEvent) -> bool {
        self.0.apply(key, token, event)
    }

    fn finish(&mut self, key: &LookupKey, token: u64) {
        self.0.finish(key, token);
    }

    fn follow(&mut self, key: &LookupKey) -> Option<Follow> {
        let events = self.0.subscribe(key)?;
        Some(Box::pin(events.map(|event| match event {
            StreamsEvent::Groups(groups) => Shared::Groups(groups),
            StreamsEvent::NoSources => Shared::NoSources,
            StreamsEvent::Failed(kind) => Shared::Failed(kind),
        })))
    }

    fn groups(&self, key: &LookupKey) -> Option<Arc<Vec<StreamGroup>>> {
        Some(self.0.get(key.0, &key.1)?.groups.clone())
    }

    fn release(&mut self) {
        self.0.release();
    }

    fn invalidate(&mut self, mut start: impl FnMut(&LookupKey, u64) -> Task<()>) {
        for (key, waiting) in self.0.invalidate() {
            let again = key.clone();
            let now = Instant::now();
            self.0
                .begin(key, false, waiting, now, |token| start(&again, token));
        }
    }
}

pub const PAGE_TTL: Duration = FRESH;
pub const PLAY_TTL: Duration = LAUNCH_FRESH;
pub const FAILED_TTL: Duration = RETRY;
pub const CAPACITY: usize = KEPT;
