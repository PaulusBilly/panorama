//! Verified chunks held in memory, newest use last to go.
use std::{collections::VecDeque, sync::Mutex};

use bytes::Bytes;

use crate::media::lock;

/// 48 MB. Friends watching together ask for the same chunk within seconds of each other, and the
/// player's own cache holds what it has read ahead.
const HELD: usize = 24;

#[derive(Default)]
pub(super) struct Store(Mutex<VecDeque<(u64, Bytes)>>);

impl Store {
    pub fn get(&self, index: u64) -> Option<Bytes> {
        let mut held = lock(&self.0);
        let at = held.iter().position(|(held, _)| *held == index)?;
        let chunk = held.remove(at)?;
        let bytes = chunk.1.clone();
        held.push_back(chunk);
        Some(bytes)
    }

    pub fn put(&self, index: u64, bytes: Bytes) {
        let mut held = lock(&self.0);
        held.retain(|(held, _)| *held != index);
        held.push_back((index, bytes));
        if held.len() > HELD {
            held.pop_front();
        }
    }

    pub fn clear(&self) {
        lock(&self.0).clear();
    }
}
