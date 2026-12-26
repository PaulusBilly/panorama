// Panorama: this file is not part of upstream librqbit.

//! Which peers were asked for which chunks of one in-flight piece.
//!
//! Upstream asks a single peer for all of a piece. A stream can read nothing of a piece until all
//! of it arrived, so with the 8 and 16 MiB pieces of large films it waited for one peer's upload
//! speed while the others had nothing to do. Here every peer takes chunks from the same piece.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::type_aliases::PeerHandle;

/// A peer can always hold this many chunks of a piece it shares, 128 KiB.
const MIN_SHARE: usize = 8;
/// A peer takes over at most this many chunks at a time that others were asked for, 512 KiB.
const MAX_ASK_AGAIN: usize = 32;

#[derive(Debug, Clone, Default)]
struct Chunk {
    asked: Vec<PeerHandle>,
    /// When it was last claimed or, once the request got past the rate limiter, sent.
    since: Option<Instant>,
    arrived: Option<Arrived>,
}

/// Who sent a chunk, and a hash of what it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arrived {
    pub from: PeerHandle,
    pub hash: u64,
}

#[derive(Debug, Clone)]
pub struct ChunkClaims {
    chunks: Vec<Chunk>,
    /// Chunks each peer was asked for and has not delivered.
    held: HashMap<PeerHandle, usize>,
    free: usize,
    /// No chunk before this one is free.
    first_free: usize,
}

impl ChunkClaims {
    pub fn new(chunks: usize) -> Self {
        Self {
            chunks: vec![Chunk::default(); chunks],
            held: HashMap::new(),
            free: chunks,
            first_free: 0,
        }
    }

    /// What the piece is made of, chunk by chunk.
    pub fn arrivals(&self) -> Vec<Option<Arrived>> {
        self.chunks.iter().map(|c| c.arrived).collect()
    }

    /// How many chunks there are, and how many of them arrived.
    pub fn progress(&self) -> (usize, usize) {
        let arrived = self.chunks.iter().filter(|c| c.arrived.is_some()).count();
        (self.chunks.len(), arrived)
    }

    /// Whether there are chunks nobody was asked for.
    pub fn any_free(&self) -> bool {
        self.free > 0
    }

    /// Peers with chunks still to deliver.
    pub fn holders(&self) -> impl Iterator<Item = PeerHandle> + '_ {
        self.held.keys().copied()
    }

    fn held_by(&self, peer: PeerHandle) -> usize {
        self.held.get(&peer).copied().unwrap_or_default()
    }

    /// Claims the first chunk nobody was asked for.
    pub fn claim(&mut self, peer: PeerHandle) -> Option<u32> {
        if self.free == 0 {
            return None;
        }
        let index = (self.first_free..self.chunks.len())
            .find(|i| self.chunks[*i].arrived.is_none() && self.chunks[*i].asked.is_empty())?;
        self.first_free = index + 1;
        self.free -= 1;
        Some(self.hand_out(index, peer))
    }

    /// Like `claim`, but leaves the other peers their part, so that the piece is not held up by a
    /// slow peer that took much of it.
    pub fn claim_share(&mut self, peer: PeerHandle) -> Option<u32> {
        let held = self.held_by(peer);
        let peers = self.held.len() + usize::from(held == 0);
        if held >= MIN_SHARE.max((self.free + held) / peers) {
            return None;
        }
        self.claim(peer)
    }

    /// Claims a chunk other peers were asked for but have not delivered for `patience`: one from
    /// the peer with the most left to send.
    pub fn claim_again(&mut self, peer: PeerHandle, patience: Duration) -> Option<u32> {
        if self.free > 0 || self.held_by(peer) >= MAX_ASK_AGAIN {
            return None;
        }
        let index = (0..self.chunks.len())
            .filter(|i| {
                let chunk = &self.chunks[*i];
                chunk.arrived.is_none()
                    && !chunk.asked.contains(&peer)
                    && chunk.since.is_some_and(|at| at.elapsed() >= patience)
            })
            .max_by_key(|i| {
                let chunk = &self.chunks[*i];
                let left = chunk.asked.iter().map(|p| self.held_by(*p)).min();
                (std::cmp::Reverse(chunk.asked.len()), left)
            })?;
        Some(self.hand_out(index, peer))
    }

    fn hand_out(&mut self, index: usize, peer: PeerHandle) -> u32 {
        let chunk = &mut self.chunks[index];
        chunk.asked.push(peer);
        chunk.since = Some(Instant::now());
        *self.held.entry(peer).or_default() += 1;
        #[allow(clippy::cast_possible_truncation)]
        {
            index as u32
        }
    }

    /// Notes that the request is on its way. False if the chunk is no longer wanted from the peer.
    pub fn sent(&mut self, peer: PeerHandle, chunk: u32) -> bool {
        match self.chunks.get_mut(chunk as usize) {
            Some(chunk) if chunk.asked.contains(&peer) => {
                chunk.since = Some(Instant::now());
                true
            }
            _ => false,
        }
    }

    /// Accepts a chunk from a peer that was asked for it, once. Returns the other peers that were
    /// asked for it too.
    pub fn arrived(&mut self, chunk: u32, arrived: Arrived) -> Option<Vec<PeerHandle>> {
        let peer = arrived.from;
        let chunk = self.chunks.get_mut(chunk as usize)?;
        if chunk.arrived.is_some() || !chunk.asked.contains(&peer) {
            return None;
        }
        chunk.arrived = Some(arrived);
        let mut asked = std::mem::take(&mut chunk.asked);
        for peer in &asked {
            self.let_go(*peer);
        }
        asked.retain(|p| *p != peer);
        Some(asked)
    }

    fn let_go(&mut self, peer: PeerHandle) {
        if let Some(held) = self.held.get_mut(&peer) {
            *held -= 1;
            if *held == 0 {
                self.held.remove(&peer);
            }
        }
    }

    /// Frees what the peer was asked for and has not delivered.
    pub fn release(&mut self, peer: PeerHandle) {
        if self.held.remove(&peer).is_none() {
            return;
        }
        for (index, chunk) in self.chunks.iter_mut().enumerate() {
            let before = chunk.asked.len();
            chunk.asked.retain(|p| *p != peer);
            if chunk.asked.len() != before && chunk.asked.is_empty() {
                chunk.since = None;
                self.free += 1;
                self.first_free = self.first_free.min(index);
            }
        }
    }
}
