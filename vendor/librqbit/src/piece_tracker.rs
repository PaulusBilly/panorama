//! Coordinates piece download state by wrapping ChunkTracker with inflight piece tracking.
//!
//! This module provides the [`PieceTracker`] type which encapsulates the relationship between
//! queued pieces (in ChunkTracker) and in-flight pieces (being downloaded by a peer).
//!
//! The key invariant maintained is: a piece is in exactly one state at any time:
//! - HAVE (completed)
//! - QUEUED (available to download)
//! - IN_FLIGHT (currently being downloaded)
//! - NOT_NEEDED (not selected for download)

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use buffers::ByteBuf;
use librqbit_core::lengths::ValidPieceIndex;
use peer_binary_protocol::Piece;

use crate::{
    chunk_claims::{Arrived, ChunkClaims},
    chunk_tracker::{ChunkMarkingResult, ChunkTracker},
    file_info::FileInfo,
    type_aliases::{FileInfos, FilePriorities, PeerHandle},
};

/// Tracks a piece currently being downloaded.
#[derive(Debug, Clone)]
pub struct InflightPiece {
    pub peer: PeerHandle,
    pub started: Instant,
    // Panorama: added. Whether peers other than the one above may be asked for its chunks.
    pub shareable: bool,
    pub claims: ChunkClaims,
    // Panorama: added. Its peer left or stopped sending, with part of the piece here already.
    pub orphaned: bool,
    // Panorama: added. How often it was taken from a peer that made too little headway.
    pub taken: u32,
}

/// Result of attempting to acquire a piece.
#[derive(Debug)]
pub enum AcquireResult {
    /// A new piece was reserved from the queue.
    Reserved(ValidPieceIndex),
    /// A piece was stolen from a slower peer.
    Stolen {
        piece: ValidPieceIndex,
        from_peer: PeerHandle,
    },
    /// No pieces are available for this peer.
    NoneAvailable,
}

/// Panorama: added. A chunk to ask a peer for.
#[derive(Debug, PartialEq, Eq)]
pub struct Claimed {
    pub piece: ValidPieceIndex,
    pub chunk: u32,
    /// The peer the piece was taken from for it. The caller must call `peers.on_steal()`.
    pub taken_from: Option<PeerHandle>,
}

/// Panorama: added. What a peer that must send all of a piece has to show for it, see `is_stuck`.
const MIN_HEADWAY: Duration = Duration::from_secs(2);
/// Panorama: added. One that will send the rest within this time may do so.
const SOON_ENOUGH: Duration = Duration::from_secs(30);

/// Parameters for acquiring a piece.
pub struct AcquireRequest<'a, I, P, S>
where
    I: Iterator<Item = ValidPieceIndex>,
    P: Fn(ValidPieceIndex) -> bool,
    S: Fn(ValidPieceIndex) -> bool,
{
    /// The peer requesting a piece.
    pub peer: PeerHandle,
    /// The peer's average piece download time (for steal calculations).
    pub peer_avg_time: Option<Duration>,
    /// Priority pieces to check first (e.g., for streaming).
    pub priority_pieces: I,
    /// File download priority ordering.
    pub file_priorities: &'a FilePriorities,
    /// File metadata for iterating pieces.
    pub file_infos: &'a FileInfos,
    /// Returns true if the peer has the given piece.
    pub peer_has_piece: P,
    /// Returns true if the piece can be stolen (e.g., not locked for writing).
    pub can_steal: S,
}

/// Coordinates piece download state.
///
/// Wraps a [`ChunkTracker`] with tracking of which pieces are currently being downloaded
/// (in-flight) and by which peer. This ensures that:
///
/// - A piece is only assigned to one peer at a time (unless stolen)
/// - Pieces are properly requeued when a peer dies
/// - State transitions maintain invariants
pub struct PieceTracker {
    chunks: ChunkTracker,
    inflight: HashMap<ValidPieceIndex, InflightPiece>,
    // Panorama: added. Pieces whose hash is being checked. They are neither in-flight nor have,
    // and must not be handed out again.
    checking: HashSet<ValidPieceIndex>,
    // Panorama: added. What pieces of a wrong hash that several peers sent were made of. One peer
    // sends such a piece again, and once it is right, the comparison tells who sent wrong chunks.
    wrong: HashMap<ValidPieceIndex, Vec<Option<Arrived>>>,
    // Panorama: added. Peers that sent wrong chunks. They get whole pieces only.
    liars: HashSet<PeerHandle>,
}

impl PieceTracker {
    // === CONSTRUCTION ===

    /// Create a new PieceTracker wrapping the given ChunkTracker.
    pub fn new(chunks: ChunkTracker) -> Self {
        Self {
            chunks,
            inflight: HashMap::new(),
            checking: HashSet::new(),
            wrong: HashMap::new(),
            liars: HashSet::new(),
        }
    }

    /// Read-only access to the underlying ChunkTracker.
    pub fn chunks(&self) -> &ChunkTracker {
        &self.chunks
    }

    /// Consume the PieceTracker, requeuing any in-flight pieces.
    ///
    /// This is used when pausing a torrent - any pieces that were being downloaded
    /// need to be put back in the queue so they can be re-downloaded on resume.
    pub fn into_chunks(mut self) -> ChunkTracker {
        // Requeue all in-flight pieces so they'll be re-downloaded on resume
        for piece in self.inflight.into_keys().chain(self.checking) {
            self.chunks.mark_piece_broken_if_not_have(piece);
        }
        self.chunks
    }

    // === PIECE ACQUISITION ===

    /// Attempt to acquire a piece for the requesting peer.
    ///
    /// The acquisition strategy is:
    /// 1. Try to steal a piece from a peer that's 10x slower
    /// 2. Try to reserve a piece from the queue (priority pieces first)
    /// 3. Try to steal a piece from a peer that's 3x slower
    ///
    /// If `Stolen` is returned, the caller MUST call `peers.on_steal()` to notify
    /// the old peer and update counters.
    pub fn acquire_piece<I, P, S>(&mut self, mut req: AcquireRequest<I, P, S>) -> AcquireResult
    where
        I: Iterator<Item = ValidPieceIndex>,
        P: Fn(ValidPieceIndex) -> bool,
        S: Fn(ValidPieceIndex) -> bool,
    {
        // 1. Try steal with 10x threshold (very slow peer)
        if let Some(result) = self.try_steal(&req, 10.0) {
            return result;
        }

        // 2. Try reserve from priority_pieces then queued pieces
        // First check priority pieces that aren't already downloaded or in-flight
        for piece in &mut req.priority_pieces {
            // Panorama: the rest of a piece whose peer left.
            if (req.peer_has_piece)(piece) && self.adopt(piece, req.peer) {
                return AcquireResult::Reserved(piece);
            }
            if !self.chunks.is_piece_have(piece)
                && !self.inflight.contains_key(&piece)
                && !self.checking.contains(&piece)
                && (req.peer_has_piece)(piece)
            {
                return self.reserve_piece(piece, req.peer);
            }
        }

        // Then check naturally ordered queued pieces
        // Note: iter_queued_pieces only returns pieces in queue_pieces (not in-flight)
        let queued: Vec<_> = self
            .chunks
            .iter_queued_pieces(req.file_priorities, req.file_infos)
            .collect();

        for piece in queued {
            // Panorama: selecting its file again queues a piece whose hash is being checked.
            if (req.peer_has_piece)(piece) && !self.checking.contains(&piece) {
                return self.reserve_piece(piece, req.peer);
            }
        }

        // Panorama: added, as above.
        let orphans: Vec<_> = self
            .inflight
            .iter()
            .filter(|(_, info)| info.orphaned)
            .map(|(p, _)| *p)
            .collect();
        for piece in orphans {
            if (req.peer_has_piece)(piece) && self.adopt(piece, req.peer) {
                return AcquireResult::Reserved(piece);
            }
        }

        // 3. Try steal with 3x threshold (moderately slow peer)
        if let Some(result) = self.try_steal(&req, 3.0) {
            return result;
        }

        AcquireResult::NoneAvailable
    }

    /// Reserve a piece: remove from queue, add to inflight.
    fn reserve_piece(&mut self, piece: ValidPieceIndex, peer: PeerHandle) -> AcquireResult {
        self.chunks.reserve_needed_piece(piece);
        self.inflight.insert(
            piece,
            InflightPiece {
                peer,
                started: Instant::now(),
                shareable: self.may_share(piece, peer),
                claims: ChunkClaims::new(self.chunks_in(piece)),
                orphaned: false,
                taken: 0,
            },
        );
        AcquireResult::Reserved(piece)
    }

    /// Try to steal a piece from a slower peer.
    fn try_steal<I, P, S>(
        &mut self,
        req: &AcquireRequest<I, P, S>,
        threshold: f64,
    ) -> Option<AcquireResult>
    where
        I: Iterator<Item = ValidPieceIndex>,
        P: Fn(ValidPieceIndex) -> bool,
        S: Fn(ValidPieceIndex) -> bool,
    {
        let my_avg = req.peer_avg_time?;
        let min_elapsed = Duration::from_secs_f64(my_avg.as_secs_f64() * threshold);

        // Find the slowest piece from another peer that exceeds threshold
        // and that the stealing peer actually has (can download)
        let (piece, old_peer, _) = self
            .inflight
            .iter()
            .filter(|(_, info)| info.peer != req.peer)
            // Panorama: others help with a shareable piece, so its owner needs no replacing.
            .filter(|(_, info)| !info.shareable)
            .filter(|(p, _)| (req.peer_has_piece)(**p))
            .map(|(p, info)| (*p, info.peer, info.started.elapsed()))
            .filter(|(_, _, elapsed)| *elapsed >= min_elapsed)
            .max_by_key(|(_, _, elapsed)| *elapsed)?;

        // Check can_steal (e.g., per_piece_lock)
        if !(req.can_steal)(piece) {
            return None;
        }

        // Update ownership (piece stays in inflight, just changes owner)
        self.start_over(piece, req.peer);

        Some(AcquireResult::Stolen {
            piece,
            from_peer: old_peer,
        })
    }

    // === CHUNKS (Panorama: this section is added) ===

    fn chunks_in(&self, piece: ValidPieceIndex) -> usize {
        self.chunks.get_lengths().chunks_per_piece(piece) as usize
    }

    /// Whether a piece this peer begins may have chunks from others.
    fn may_share(&self, piece: ValidPieceIndex, peer: PeerHandle) -> bool {
        !self.liars.contains(&peer) && !self.wrong.contains_key(&piece)
    }

    /// Gives a piece that must come from one peer to another, which sends all of it.
    fn start_over(&mut self, piece: ValidPieceIndex, peer: PeerHandle) {
        self.chunks.mark_piece_broken_if_not_have(piece);
        self.chunks.reserve_needed_piece(piece);
        let claims = ChunkClaims::new(self.chunks_in(piece));
        if let Some(info) = self.inflight.get_mut(&piece) {
            info.claims = claims;
            info.peer = peer;
            info.started = Instant::now();
            info.taken += 1;
        }
    }

    /// Hands a peer the rest of a piece that was left behind.
    fn adopt(&mut self, piece: ValidPieceIndex, peer: PeerHandle) -> bool {
        let Some(info) = self.open_to(piece, peer) else {
            return false;
        };
        if !info.orphaned || !info.claims.any_free() {
            return false;
        }
        info.orphaned = false;
        info.peer = peer;
        true
    }

    /// Whether a piece that must come from one peer would be here much sooner from this one, even
    /// from the start. `try_steal` can't tell while peers share their pieces, as it goes by how
    /// long whole ones took. Each time the piece is taken, the next peer gets longer to show what
    /// it can do, so that two of them don't take it from each other for ever.
    fn is_stuck(info: &InflightPiece, per_chunk: Option<Duration>) -> bool {
        let elapsed = info.started.elapsed();
        if elapsed < MIN_HEADWAY * (1 << info.taken.min(5)) {
            return false;
        }
        let (chunks, arrived) = info.claims.progress();
        if arrived == 0 {
            return true;
        }
        let left = elapsed.as_secs_f64() * (chunks - arrived) as f64 / arrived as f64;
        // What a peer takes for a chunk is a guess, made while it sent a few at a time.
        left > SOON_ENOUGH.as_secs_f64()
            && per_chunk.is_some_and(|mine| left > 4.0 * mine.as_secs_f64() * chunks as f64)
    }

    /// The piece, if this peer may be asked for chunks of it.
    fn open_to(&mut self, piece: ValidPieceIndex, peer: PeerHandle) -> Option<&mut InflightPiece> {
        let liar = self.liars.contains(&peer);
        self.inflight
            .get_mut(&piece)
            .filter(|info| info.peer == peer || (info.shareable && !liar))
    }

    /// Claims a chunk of a piece a stream waits for, reserving the piece if nobody has.
    /// `per_chunk` is what the peer takes for a chunk, if known.
    pub fn claim_awaited(
        &mut self,
        peer: PeerHandle,
        awaited: &[ValidPieceIndex],
        patience: Duration,
        per_chunk: Option<Duration>,
        peer_has_piece: impl Fn(ValidPieceIndex) -> bool,
        can_steal: impl Fn(ValidPieceIndex) -> bool,
    ) -> Option<Claimed> {
        for piece in awaited.iter().copied().filter(|p| peer_has_piece(*p)) {
            if !self.chunks.is_piece_have(piece)
                && !self.inflight.contains_key(&piece)
                && !self.checking.contains(&piece)
            {
                self.reserve_piece(piece, peer);
            }
            let mut taken_from = None;
            if !self.liars.contains(&peer)
                && let Some(info) = self.inflight.get(&piece)
                && !info.shareable
                && info.peer != peer
                && Self::is_stuck(info, per_chunk)
                && can_steal(piece)
            {
                taken_from = Some(info.peer);
                self.start_over(piece, peer);
            }
            if let Some(info) = self.open_to(piece, peer)
                && let Some(chunk) = info
                    .claims
                    .claim_share(peer)
                    .or_else(|| info.claims.claim_again(peer, patience))
            {
                return Some(Claimed {
                    piece,
                    chunk,
                    taken_from,
                });
            }
        }
        None
    }

    /// Claims a chunk of the piece the peer is working on.
    pub fn claim_in(&mut self, peer: PeerHandle, piece: ValidPieceIndex) -> Option<u32> {
        let info = self.open_to(piece, peer)?;
        if info.peer == peer {
            info.orphaned = false;
            info.claims.claim(peer)
        } else {
            info.claims.claim_share(peer)
        }
    }

    /// Claims a chunk of any piece other peers are working on, for a peer with nothing to reserve:
    /// a free one, or else one that has not come for `patience`.
    pub fn claim_anywhere(
        &mut self,
        peer: PeerHandle,
        priority_pieces: impl Iterator<Item = ValidPieceIndex>,
        patience: Duration,
        peer_has_piece: impl Fn(ValidPieceIndex) -> bool,
    ) -> Option<(ValidPieceIndex, u32)> {
        let selected: Vec<_> = self
            .inflight
            .keys()
            .copied()
            .filter(|p| self.chunks.get_selected_pieces()[p.get_usize()])
            .collect();
        let pieces: Vec<_> = priority_pieces
            .chain(selected)
            .filter(|p| self.inflight.contains_key(p) && peer_has_piece(*p))
            .collect();
        if let Some(free) = pieces
            .iter()
            .find_map(|p| Some((*p, self.claim_in(peer, *p)?)))
        {
            return Some(free);
        }
        pieces.into_iter().find_map(|p| {
            let info = self.open_to(p, peer)?;
            Some((p, info.claims.claim_again(peer, patience)?))
        })
    }

    /// See [`ChunkClaims::sent`].
    pub fn chunk_sent(&mut self, peer: PeerHandle, piece: ValidPieceIndex, chunk: u32) -> bool {
        self.inflight
            .get_mut(&piece)
            .is_some_and(|info| info.claims.sent(peer, chunk))
    }

    /// See [`ChunkClaims::arrived`].
    pub fn chunk_arrived(
        &mut self,
        piece: ValidPieceIndex,
        chunk: u32,
        arrived: Arrived,
    ) -> Option<Vec<PeerHandle>> {
        self.inflight
            .get_mut(&piece)?
            .claims
            .arrived(chunk, arrived)
    }

    /// Settles who sent wrong chunks, now that the hash of a piece was checked. Returns them.
    pub fn judge(
        &mut self,
        piece: ValidPieceIndex,
        arrivals: Vec<Option<Arrived>>,
        hash_ok: bool,
    ) -> HashSet<PeerHandle> {
        let mut liars = HashSet::new();
        if hash_ok {
            for (was, is) in self.wrong.remove(&piece).iter().flatten().zip(&arrivals) {
                if let (Some(was), Some(is)) = (was, is)
                    && was.hash != is.hash
                {
                    liars.insert(was.from);
                }
            }
        } else {
            let from: HashSet<_> = arrivals.iter().flatten().map(|a| a.from).collect();
            if from.len() == 1 {
                liars = from;
            } else {
                self.wrong.insert(piece, arrivals);
            }
        }
        // Other pieces they had a part in were probably wrong because of them.
        self.wrong
            .retain(|_, chunks| !chunks.iter().flatten().any(|c| liars.contains(&c.from)));
        self.liars.extend(&liars);
        liars
    }

    // === PIECE COMPLETION ===

    /// Remove piece from inflight tracking (e.g., after all chunks received).
    ///
    /// Returns what was tracked of it if piece was in-flight.
    /// Note: Does NOT mark the piece as downloaded - caller should do hash check
    /// and then call `mark_piece_hash_ok` or `mark_piece_hash_failed`.
    pub fn take_inflight(&mut self, piece: ValidPieceIndex) -> Option<InflightPiece> {
        let inflight = self.inflight.remove(&piece)?;
        self.checking.insert(piece);
        Some(inflight)
    }

    /// Mark piece as downloaded after successful hash verification.
    pub fn mark_piece_hash_ok(&mut self, piece: ValidPieceIndex) {
        self.chunks.mark_piece_downloaded(piece);
        self.checking.remove(&piece);
        // Panorama: while its hash was being checked the piece was neither in-flight nor have, so
        // another peer may have reserved it. That reservation would never end, and idle peers
        // would keep stealing the piece from each other and downloading it again.
        self.inflight.remove(&piece);
    }

    /// Mark piece as failed after hash verification failure - requeues the piece.
    pub fn mark_piece_hash_failed(&mut self, piece: ValidPieceIndex) {
        self.checking.remove(&piece);
        self.chunks.mark_piece_broken_if_not_have(piece);
    }

    /// Release all pieces owned by a peer (on peer death).
    ///
    /// Moves all pieces owned by the peer from IN_FLIGHT back to QUEUED.
    /// Returns the number of pieces released.
    pub fn release_pieces_owned_by(&mut self, peer: PeerHandle) -> usize {
        // Panorama: added.
        let left = self.release_claims(peer);

        // Collect pieces to release (can't modify while iterating)
        let pieces_to_release: Vec<_> = self
            .inflight
            .iter()
            .filter(|(_, info)| info.peer == peer && !info.orphaned)
            .map(|(p, _)| *p)
            .collect();

        let count = left + pieces_to_release.len();
        for piece in pieces_to_release {
            self.inflight.remove(&piece);
            self.chunks.mark_piece_broken_if_not_have(piece);
        }
        count
    }

    /// Panorama: added. Lets others have what the peer was asked for and did not deliver. A piece
    /// it shares goes to another peer that is sending it, or waits for one with what arrived of
    /// it. One that must come from this peer alone stays with it, until `is_stuck`. Returns how
    /// many pieces were left to nobody.
    pub fn release_claims(&mut self, peer: PeerHandle) -> usize {
        let mut left = 0;
        let mut untouched = Vec::new();
        for (piece, info) in &mut self.inflight {
            info.claims.release(peer);
            if info.peer != peer || !info.shareable {
                continue;
            }
            if let Some(other) = info.claims.holders().next() {
                info.peer = other;
                info.orphaned = false;
            } else if info.claims.progress().1 > 0 {
                info.orphaned = true;
                left += 1;
            } else {
                untouched.push(*piece);
            }
        }
        left += untouched.len();
        for piece in untouched {
            self.inflight.remove(&piece);
            self.chunks.mark_piece_broken_if_not_have(piece);
        }
        left
    }

    // === QUERIES ===

    /// Get the inflight info for a piece, if it's currently being downloaded.
    #[allow(dead_code)]
    pub fn get_inflight(&self, piece: ValidPieceIndex) -> Option<&InflightPiece> {
        self.inflight.get(&piece)
    }

    /// Check if a piece is currently in-flight.
    #[allow(dead_code)]
    pub fn is_inflight(&self, piece: ValidPieceIndex) -> bool {
        self.inflight.contains_key(&piece)
    }

    /// Get the number of pieces currently in-flight.
    #[allow(dead_code)]
    pub fn inflight_count(&self) -> usize {
        self.inflight.len()
    }

    // === PASS-THROUGH METHODS ===

    /// Mark a chunk as downloaded. Returns the result indicating if the piece is complete.
    pub fn mark_chunk_downloaded(
        &mut self,
        piece: &Piece<ByteBuf<'_>>,
    ) -> Option<ChunkMarkingResult> {
        self.chunks.mark_chunk_downloaded(piece)
    }

    /// Update which files are selected for download.
    pub fn update_only_files(
        &mut self,
        file_infos: &FileInfos,
        new_only_files: &HashSet<usize>,
    ) -> anyhow::Result<crate::chunk_tracker::HaveNeededSelected> {
        self.chunks.update_only_files(file_infos, new_only_files)
    }

    /// Update per-file have bytes when a piece completes. Returns remaining bytes for the file.
    pub fn update_file_have_on_piece_completed(
        &mut self,
        piece_id: ValidPieceIndex,
        file_id: usize,
        file_info: &FileInfo,
    ) -> u64 {
        self.chunks
            .update_file_have_on_piece_completed(piece_id, file_id, file_info)
    }

    /// Flush the have pieces bitfield to disk.
    pub fn flush_have_pieces(&mut self, flush_async: bool) -> anyhow::Result<()> {
        self.chunks.get_have_pieces_mut().flush(flush_async)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bitv::BitV as BitVTrait, type_aliases::BF};
    use librqbit_core::lengths::Lengths;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    fn peer(id: u8) -> PeerHandle {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, id)), 6881)
    }

    /// Create a simple ChunkTracker for testing.
    /// Creates a torrent with the specified number of pieces, all selected.
    fn make_test_chunk_tracker(num_pieces: u32) -> ChunkTracker {
        // Create a simple single-file torrent
        let piece_length = 16384u32; // 16KB pieces
        let total_length = piece_length as u64 * num_pieces as u64;

        let lengths = Lengths::new(total_length, piece_length).unwrap();

        let bf_len = lengths.piece_bitfield_bytes();

        // No pieces downloaded yet (empty have)
        let have = BF::from_boxed_slice(vec![0u8; bf_len].into_boxed_slice());

        // All pieces selected
        let mut selected = BF::from_boxed_slice(vec![0u8; bf_len].into_boxed_slice());
        for i in 0..num_pieces as usize {
            selected.set(i, true);
        }

        // Single file spanning all pieces
        let file_infos = vec![crate::file_info::FileInfo {
            relative_filename: "test.dat".into(),
            offset_in_torrent: 0,
            len: total_length,
            piece_range: 0..num_pieces,
            attrs: Default::default(),
        }];

        ChunkTracker::new(have.into_dyn(), selected, lengths, &file_infos).unwrap()
    }

    fn make_test_file_infos(num_pieces: u32) -> FileInfos {
        let piece_length = 16384u64;
        vec![crate::file_info::FileInfo {
            relative_filename: "test.dat".into(),
            offset_in_torrent: 0,
            len: piece_length * num_pieces as u64,
            piece_range: 0..num_pieces,
            attrs: Default::default(),
        }]
    }

    fn make_default_file_priorities(file_infos: &FileInfos) -> FilePriorities {
        (0..file_infos.len()).collect()
    }

    #[test]
    fn test_new_piece_tracker() {
        let chunks = make_test_chunk_tracker(10);
        let tracker = PieceTracker::new(chunks);
        assert_eq!(tracker.inflight_count(), 0);
    }

    #[test]
    fn test_reserve_piece_from_queue() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            priority_pieces: std::iter::empty(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true, // Peer has all pieces
            can_steal: |_| true,
        });

        // Should reserve piece 0 (first in queue)
        match result {
            AcquireResult::Reserved(piece) => {
                assert_eq!(piece.get(), 0);
                assert!(tracker.is_inflight(piece));
                assert_eq!(tracker.inflight_count(), 1);
            }
            _ => panic!("Expected Reserved, got {:?}", result),
        }
    }

    #[test]
    fn test_reserve_filters_by_peer_has_piece() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        // Peer only has piece 2 and later
        // Note: iter_queued_pieces iterates in order: first, last, middle
        // So for 0..5: 0, 4, 1, 2, 3
        // With filter >= 2, we get 4 first (skips 0, takes 4)
        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            priority_pieces: std::iter::empty(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |p| p.get() >= 2,
            can_steal: |_| true,
        });

        match result {
            AcquireResult::Reserved(piece) => {
                // Got piece 4 (first one peer has in iteration order)
                assert!(piece.get() >= 2, "Should have gotten a piece >= 2");
            }
            _ => panic!("Expected Reserved, got {:?}", result),
        }
    }

    #[test]
    fn test_complete_piece() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        // Reserve a piece first
        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            priority_pieces: std::iter::empty(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        });

        let piece = match result {
            AcquireResult::Reserved(p) => p,
            _ => panic!("Expected Reserved"),
        };

        // Complete the piece (take_inflight + hash check + mark_piece_hash_ok)
        let duration = tracker.take_inflight(piece);
        assert!(duration.is_some());
        assert!(!tracker.is_inflight(piece));
        // Simulate successful hash check
        tracker.mark_piece_hash_ok(piece);
        assert!(tracker.chunks().is_piece_have(piece));
    }

    #[test]
    fn test_fail_piece_requeues() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        // Reserve piece 0
        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            priority_pieces: std::iter::empty(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        });

        let piece = match result {
            AcquireResult::Reserved(p) => p,
            _ => panic!("Expected Reserved"),
        };

        assert!(tracker.is_inflight(piece));

        // Fail the piece (take_inflight + hash check fails + mark_piece_hash_failed)
        let duration = tracker.take_inflight(piece);
        assert!(duration.is_some());
        // Simulate failed hash check
        tracker.mark_piece_hash_failed(piece);

        // Should no longer be in-flight
        assert!(!tracker.is_inflight(piece));
        // Should not be in have
        assert!(!tracker.chunks().is_piece_have(piece));
        // Should be back in queue - verify by trying to reserve it again
        let result2 = tracker.acquire_piece(AcquireRequest {
            peer: peer(2),
            peer_avg_time: None,
            priority_pieces: std::iter::empty(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |p| p == piece, // Only has the failed piece
            can_steal: |_| true,
        });

        match result2 {
            AcquireResult::Reserved(p) => assert_eq!(p, piece),
            _ => panic!("Expected piece to be re-reservable after fail"),
        }
    }

    #[test]
    fn test_release_pieces_owned_by_peer() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        let peer_a = peer(1);
        let peer_b = peer(2);

        // Peer A reserves first two pieces (order: 0, 4, 1, 2, 3)
        // So peer A gets pieces 0 and 4
        let piece_a1 = match tracker.acquire_piece(AcquireRequest {
            peer: peer_a,
            peer_avg_time: None,
            priority_pieces: std::iter::empty(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        }) {
            AcquireResult::Reserved(p) => p,
            _ => panic!("Expected Reserved"),
        };
        let piece_a2 = match tracker.acquire_piece(AcquireRequest {
            peer: peer_a,
            peer_avg_time: None,
            priority_pieces: std::iter::empty(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        }) {
            AcquireResult::Reserved(p) => p,
            _ => panic!("Expected Reserved"),
        };

        // Peer B reserves next piece
        let piece_b = match tracker.acquire_piece(AcquireRequest {
            peer: peer_b,
            peer_avg_time: None,
            priority_pieces: std::iter::empty(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        }) {
            AcquireResult::Reserved(p) => p,
            _ => panic!("Expected Reserved"),
        };

        assert_eq!(tracker.inflight_count(), 3);
        assert!(tracker.is_inflight(piece_a1));
        assert!(tracker.is_inflight(piece_a2));
        assert!(tracker.is_inflight(piece_b));

        // Peer A dies
        let released = tracker.release_pieces_owned_by(peer_a);
        assert_eq!(released, 2);
        assert_eq!(tracker.inflight_count(), 1); // Only peer B's piece remains

        // Verify peer B's piece is still in-flight
        assert!(tracker.is_inflight(piece_b));
        // Verify peer A's pieces are no longer in-flight
        assert!(!tracker.is_inflight(piece_a1));
        assert!(!tracker.is_inflight(piece_a2));
    }

    #[test]
    fn test_into_chunks_requeues_inflight() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        // Reserve pieces 0 and 1
        tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            priority_pieces: std::iter::empty(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        });
        tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            priority_pieces: std::iter::empty(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        });

        assert_eq!(tracker.inflight_count(), 2);

        // Convert back to chunks (simulates pause)
        let chunks = tracker.into_chunks();

        // Create a new tracker and verify pieces are back in queue
        let mut new_tracker = PieceTracker::new(chunks);
        let result = new_tracker.acquire_piece(AcquireRequest {
            peer: peer(2),
            peer_avg_time: None,
            priority_pieces: std::iter::empty(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        });

        // Should get piece 0 again (was requeued)
        match result {
            AcquireResult::Reserved(p) => assert_eq!(p.get(), 0),
            _ => panic!("Expected to reserve piece 0 after into_chunks"),
        }
    }

    #[test]
    fn test_priority_pieces_checked_first() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        // Priority pieces: piece 3, then piece 2
        let piece3 = tracker
            .chunks()
            .get_lengths()
            .validate_piece_index(3)
            .unwrap();
        let piece2 = tracker
            .chunks()
            .get_lengths()
            .validate_piece_index(2)
            .unwrap();
        let priority = vec![piece3, piece2];

        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            priority_pieces: priority.into_iter(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        });

        // Should get piece 3 (first priority piece)
        match result {
            AcquireResult::Reserved(p) => assert_eq!(p.get(), 3),
            _ => panic!("Expected Reserved(3), got {:?}", result),
        }
    }

    #[test]
    fn test_none_available_when_no_pieces() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        // Peer has no pieces
        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            priority_pieces: std::iter::empty(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| false, // Peer has nothing
            can_steal: |_| true,
        });

        match result {
            AcquireResult::NoneAvailable => {}
            _ => panic!("Expected NoneAvailable, got {:?}", result),
        }
    }

    #[test]
    fn test_take_inflight_nonexistent_piece_returns_none() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);
        let piece = tracker
            .chunks()
            .get_lengths()
            .validate_piece_index(0)
            .unwrap();

        // Try to take a piece that's not in-flight
        let result = tracker.take_inflight(piece);
        assert!(result.is_none());
    }

    #[test]
    fn test_steal_only_pieces_peer_has() {
        // This test verifies the fix for a bug where try_steal didn't check
        // if the stealing peer actually has the piece in their bitfield.
        // Without this check, a peer could "steal" a piece they can't download,
        // leaving it stuck in inflight forever.

        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        let peer_a = peer(1);
        let peer_b = peer(2);

        // Peer A reserves pieces 0 and 4 (first two in iteration order)
        let piece_0 = match tracker.acquire_piece(AcquireRequest {
            peer: peer_a,
            peer_avg_time: None,
            priority_pieces: std::iter::empty(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        }) {
            AcquireResult::Reserved(p) => {
                assert_eq!(p.get(), 0);
                p
            }
            _ => panic!("Expected Reserved"),
        };

        let piece_4 = match tracker.acquire_piece(AcquireRequest {
            peer: peer_a,
            peer_avg_time: None,
            priority_pieces: std::iter::empty(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        }) {
            AcquireResult::Reserved(p) => {
                assert_eq!(p.get(), 4);
                p
            }
            _ => panic!("Expected Reserved"),
        };

        // Panorama: only pieces that must come from one peer are stolen.
        for info in tracker.inflight.values_mut() {
            info.shareable = false;
        }

        // Sleep briefly so pieces become stealable
        std::thread::sleep(Duration::from_millis(5));

        // Peer B tries to acquire with:
        // - Very short avg_time (1ms) so 3x threshold = 3ms < 5ms elapsed
        // - peer_has_piece returns true ONLY for piece 4, NOT piece 0
        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer_b,
            peer_avg_time: Some(Duration::from_millis(1)),
            priority_pieces: std::iter::empty(),
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |p| p.get() == 4, // Peer B only has piece 4
            can_steal: |_| true,
        });

        // Should steal piece 4 (which peer B has), NOT piece 0 (which peer B doesn't have)
        match result {
            AcquireResult::Stolen { piece, from_peer } => {
                assert_eq!(piece, piece_4, "Should steal piece 4 (the one peer B has)");
                assert_eq!(from_peer, peer_a);
                // Verify piece 0 is still owned by peer A (wasn't stolen)
                assert_eq!(tracker.get_inflight(piece_0).unwrap().peer, peer_a);
            }
            _ => panic!("Expected Stolen, got {:?}", result),
        }
    }

    // Panorama: added.
    fn arrived(from: PeerHandle, hash: u64) -> Arrived {
        Arrived { from, hash }
    }

    // Panorama: added.
    #[test]
    fn test_wrong_piece_of_several_peers_tells_who_lied() {
        let mut tracker = PieceTracker::new(make_test_chunk_tracker(1));
        let piece = tracker
            .chunks()
            .get_lengths()
            .validate_piece_index(0)
            .unwrap();
        let (honest, liar, other) = (peer(1), peer(2), peer(3));

        let wrong = vec![Some(arrived(honest, 1)), Some(arrived(liar, 66))];
        assert!(tracker.judge(piece, wrong, false).is_empty());
        tracker.reserve_piece(piece, other);
        assert!(!tracker.get_inflight(piece).unwrap().shareable);
        assert!(tracker.claim_in(honest, piece).is_none());

        let right = vec![Some(arrived(other, 1)), Some(arrived(other, 2))];
        assert_eq!(tracker.judge(piece, right, true), HashSet::from([liar]));
        assert!(tracker.may_share(piece, honest));
        assert!(!tracker.may_share(piece, liar));
    }

    // Panorama: added.
    #[test]
    fn test_chunks_of_a_dead_peer_go_to_the_others() {
        let mut tracker = PieceTracker::new(make_test_chunk_tracker(1));
        let piece = tracker
            .chunks()
            .get_lengths()
            .validate_piece_index(0)
            .unwrap();
        tracker.reserve_piece(piece, peer(1));
        tracker.inflight.get_mut(&piece).unwrap().claims = ChunkClaims::new(3);
        assert_eq!(tracker.claim_in(peer(1), piece), Some(0));
        assert_eq!(tracker.claim_in(peer(2), piece), Some(1));

        assert_eq!(tracker.release_pieces_owned_by(peer(1)), 0);
        assert_eq!(tracker.get_inflight(piece).unwrap().peer, peer(2));
        assert_eq!(tracker.claim_in(peer(2), piece), Some(0));
        assert_eq!(tracker.claim_in(peer(2), piece), Some(2));
        assert_eq!(tracker.claim_in(peer(2), piece), None);
    }

    // Panorama: added.
    fn piece_of(tracker: &mut PieceTracker, chunks: usize, owner: PeerHandle) -> ValidPieceIndex {
        let lengths = tracker.chunks().get_lengths();
        let piece = lengths.validate_piece_index(0).unwrap();
        tracker.reserve_piece(piece, owner);
        tracker.inflight.get_mut(&piece).unwrap().claims = ChunkClaims::new(chunks);
        piece
    }

    // Panorama: added.
    #[test]
    fn test_a_piece_being_checked_is_not_handed_out_when_its_file_is_selected_again() {
        let mut tracker = PieceTracker::new(make_test_chunk_tracker(1));
        let piece = piece_of(&mut tracker, 1, peer(1));
        tracker.take_inflight(piece).unwrap();
        let files = make_test_file_infos(1);
        for selected in [HashSet::new(), HashSet::from([0])] {
            tracker.update_only_files(&files, &selected).unwrap();
        }
        let ask = |tracker: &mut PieceTracker| {
            tracker.acquire_piece(AcquireRequest {
                peer: peer(2),
                peer_avg_time: None,
                priority_pieces: std::iter::empty(),
                file_priorities: &make_default_file_priorities(&files),
                file_infos: &files,
                peer_has_piece: |_| true,
                can_steal: |_| true,
            })
        };
        assert!(matches!(ask(&mut tracker), AcquireResult::NoneAvailable));
        tracker.mark_piece_hash_failed(piece);
        assert!(matches!(ask(&mut tracker), AcquireResult::Reserved(p) if p == piece));
    }

    // Panorama: added.
    #[test]
    fn test_what_arrived_of_a_piece_outlives_its_only_peer() {
        let mut tracker = PieceTracker::new(make_test_chunk_tracker(1));
        let piece = piece_of(&mut tracker, 3, peer(1));
        assert_eq!(tracker.claim_in(peer(1), piece), Some(0));
        assert_eq!(tracker.claim_in(peer(1), piece), Some(1));
        assert!(
            tracker
                .chunk_arrived(piece, 0, arrived(peer(1), 1))
                .is_some()
        );
        assert_eq!(tracker.release_pieces_owned_by(peer(1)), 1);

        assert!(tracker.adopt(piece, peer(2)));
        assert!(!tracker.adopt(piece, peer(3)));
        assert_eq!(tracker.claim_in(peer(2), piece), Some(1));
        assert_eq!(tracker.claim_in(peer(2), piece), Some(2));
        assert_eq!(tracker.claim_in(peer(2), piece), None);
    }

    // Panorama: added.
    #[test]
    fn test_a_chunk_that_was_never_sent_is_asked_of_another_peer() {
        let mut tracker = PieceTracker::new(make_test_chunk_tracker(1));
        let piece = piece_of(&mut tracker, 1, peer(1));
        assert_eq!(tracker.claim_in(peer(1), piece), Some(0));
        let mut ask = |patience| {
            let claimed =
                tracker.claim_awaited(peer(2), &[piece], patience, None, |_| true, |_| true);
            claimed.map(|c| c.chunk)
        };
        assert_eq!(ask(Duration::from_secs(60)), None);
        assert_eq!(ask(Duration::ZERO), Some(0));
    }

    // Panorama: added.
    #[test]
    fn test_a_piece_from_one_peer_is_taken_from_it_only_if_it_crawls() {
        let mut tracker = PieceTracker::new(make_test_chunk_tracker(1));
        let piece = piece_of(&mut tracker, 100, peer(1));
        // After ten seconds, 10 of 100 chunks: the rest takes 90 more.
        let info = tracker.inflight.get_mut(&piece).unwrap();
        info.shareable = false;
        info.started = Instant::now().checked_sub(Duration::from_secs(10)).unwrap();
        for chunk in 0..10 {
            info.claims.claim(peer(1));
            info.claims.arrived(chunk, arrived(peer(1), 1));
        }
        let ask = |tracker: &mut PieceTracker, by, per_chunk| {
            tracker.claim_awaited(by, &[piece], Duration::ZERO, per_chunk, |_| true, |_| true)
        };
        let (as_slow, fast) = (Duration::from_secs(1), Duration::from_millis(100));
        assert_eq!(ask(&mut tracker, peer(2), None), None);
        assert_eq!(ask(&mut tracker, peer(2), Some(as_slow)), None);
        let taken = ask(&mut tracker, peer(2), Some(fast)).unwrap();
        assert_eq!((taken.chunk, taken.taken_from), (0, Some(peer(1))));
        // The next one gets time to begin.
        assert_eq!(ask(&mut tracker, peer(3), Some(fast)), None);
    }

    // Panorama: added.
    #[test]
    fn test_chunk_is_accepted_once() {
        let mut claims = ChunkClaims::new(1);
        assert_eq!(claims.claim(peer(1)), Some(0));
        let patience = Duration::from_secs(60);
        assert!(claims.claim_again(peer(2), patience).is_none());
        assert!(claims.sent(peer(1), 0));
        assert_eq!(claims.claim_again(peer(2), Duration::ZERO), Some(0));
        assert_eq!(claims.arrived(0, arrived(peer(3), 1)), None);
        assert_eq!(claims.arrived(0, arrived(peer(2), 1)), Some(vec![peer(1)]));
        assert_eq!(claims.arrived(0, arrived(peer(1), 1)), None);
    }
}
