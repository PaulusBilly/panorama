//! Verified pieces of chunks held in memory, newest use last to go.
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, Weak},
};

use bytes::Bytes;
use tokio::sync::Notify;

use super::pieces;
use crate::media::lock;

/// 48 MB. Friends watching together ask for the same chunk within seconds of each other, and the
/// player's own cache holds what it has read ahead.
const HELD: usize = 24;

/// What is here of one chunk. Only bytes the host vouched for are put here.
pub(super) struct Pieces {
    slots: Mutex<Vec<Option<Bytes>>>,
    /// Another piece came.
    pub grown: Notify,
}

impl Pieces {
    fn new(len: usize) -> Self {
        Self {
            slots: Mutex::new(vec![None; pieces(len)]),
            grown: Notify::new(),
        }
    }

    pub fn get(&self, at: usize) -> Option<Bytes> {
        lock(&self.slots).get(at)?.clone()
    }

    /// The first piece not here yet, `None` once the chunk is whole.
    pub fn missing(&self) -> Option<usize> {
        lock(&self.slots).iter().position(Option::is_none)
    }

    /// Whether piece `at` was still missing.
    fn put(&self, at: usize, bytes: Bytes) -> bool {
        let mut slots = lock(&self.slots);
        let Some(slot @ None) = slots.get_mut(at) else {
            return false;
        };
        *slot = Some(bytes);
        drop(slots);
        self.grown.notify_waiters();
        true
    }
}

#[derive(Default)]
pub(super) struct Store(Mutex<Shelf>);

#[derive(Default)]
struct Shelf {
    held: VecDeque<(u64, Arc<Pieces>)>,
    /// Everything held, and what someone still reads or loads after it was let go, so nobody
    /// ever loads the same chunk into two places.
    known: HashMap<u64, Weak<Pieces>>,
}

impl Store {
    /// What is here of chunk `index`, which is `len` bytes long.
    pub fn chunk(&self, index: u64, len: usize) -> Arc<Pieces> {
        let mut shelf = lock(&self.0);
        if let Some(chunk) = shelf.known.get(&index).and_then(Weak::upgrade) {
            if let Some(at) = shelf.held.iter().position(|(held, _)| *held == index)
                && let Some(used) = shelf.held.remove(at)
            {
                shelf.held.push_back(used);
            }
            return chunk;
        }
        shelf.known.retain(|_, chunk| chunk.strong_count() > 0);
        let chunk = Arc::new(Pieces::new(len));
        shelf.known.insert(index, Arc::downgrade(&chunk));
        chunk
    }

    /// Adds a piece to `chunk`, and holds the chunk from its first one on. Returns whether the
    /// piece was still missing.
    pub fn put(&self, index: u64, chunk: &Arc<Pieces>, at: usize, bytes: Bytes) -> bool {
        if !chunk.put(at, bytes) {
            return false;
        }
        let mut shelf = lock(&self.0);
        shelf.held.retain(|(held, _)| *held != index);
        shelf.held.push_back((index, chunk.clone()));
        if shelf.held.len() > HELD {
            shelf.held.pop_front();
        }
        true
    }

    pub fn clear(&self) {
        *lock(&self.0) = Shelf::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(store: &Store, index: u64, at: usize) {
        let chunk = store.chunk(index, 1 << 20);
        store.put(index, &chunk, at, Bytes::from_static(b"piece"));
    }

    #[test]
    fn part_of_a_chunk_is_kept_and_the_chunk_used_longest_ago_goes_first() {
        let store = Store::default();
        put(&store, 0, 0);
        put(&store, 0, 2);
        assert_eq!(store.chunk(0, 1 << 20).missing(), Some(1));
        put(&store, 1, 0);
        store.chunk(0, 1 << 20);
        for index in 2..=HELD as u64 {
            put(&store, index, 0);
        }
        assert!(store.chunk(0, 1 << 20).get(0).is_some());
        assert!(store.chunk(1, 1 << 20).get(0).is_none(), "let go");
    }

    #[test]
    fn a_chunk_let_go_while_it_loads_is_still_the_same_one() {
        let store = Store::default();
        let loading = store.chunk(0, 1 << 20);
        store.put(0, &loading, 0, Bytes::from_static(b"piece"));
        for index in 1..=HELD as u64 {
            put(&store, index, 0);
        }
        assert!(Arc::ptr_eq(&loading, &store.chunk(0, 1 << 20)));
    }
}
