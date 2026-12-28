//! Probing and warm-up.

use super::{
    CHUNK_BYTES, MediaWarmResult,
    outage::{REFRESH_LIMIT, share},
    session::{Mode, Session, cancelled},
};
use super::{MediaProxyEvent, ProbeResult};
use crate::media::{
    MediaError,
    fetch::{FetchResponse, MediaSource},
    lock,
    range::{header, media_validator, validate_media_range},
};
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

/// How a source answered a probe. Nothing of the session changes until [`Session::take`].
enum Answer {
    Ranged { response: FetchResponse, total: u64 },
    Whole { source: MediaSource, page: bool },
}

/// Whether an answer is a page or a message, such as a login or an expiry notice, not a video.
/// Explicit document/API types are always rejected; `text/plain` is only rejected when there is
/// no multi-megabyte ranged video (`total` missing or under one chunk) so a sloppy host serving
/// an MKV/MP4 as `text/plain` still plays.
fn is_page(headers: &http::HeaderMap, total: Option<u64>) -> bool {
    let kind = header(headers, "content-type")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if [
        "text/html",
        "text/xml",
        "application/json",
        "application/xhtml+xml",
        "application/xml",
    ]
    .iter()
    .any(|page| kind.starts_with(page))
    {
        return true;
    }
    kind.starts_with("text/") && total.is_none_or(|size| size < CHUNK_BYTES)
}

impl Session {
    pub async fn prepare(self: &Arc<Self>) -> Result<Mode, MediaError> {
        let _guard = self.prepare_lock.lock().await;
        if self.stopped() {
            return Err(lock(&self.state)
                .error
                .clone()
                .unwrap_or(MediaError::Closed));
        }
        if self.unreachable() {
            return Err(MediaError::Transport);
        }
        if let Some(mode) = lock(&self.state).mode {
            return Ok(mode);
        }
        let started = Instant::now();
        let guess = self.preloading();
        let mut result = self.probe().await;
        // Play joined a guess that was already failing, and gets a try of its own. A refused
        // link was already looked up afresh, if Play could.
        if guess
            && !self.preloading()
            && !self.stopped()
            && matches!(&result, Err(error) if !error.link_refused())
        {
            result = self.probe().await;
        }
        self.emit(MediaProxyEvent::Probe {
            result: match result {
                Ok(Mode::Ranged) => ProbeResult::Ranged,
                Ok(Mode::Passthrough) => ProbeResult::Passthrough,
                Err(_) => ProbeResult::Failed,
            },
            status: match &result {
                Ok(Mode::Ranged) => Some(206),
                Ok(Mode::Passthrough) => Some(200),
                Err(MediaError::Status(status)) => Some(*status),
                _ => None,
            },
            ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
            error: result.as_ref().err().cloned(),
        });
        if let Err(error) = &result {
            let mut state = lock(&self.state);
            state.error = Some(error.clone());
            if matches!(error, MediaError::Transport | MediaError::Representation(_)) {
                state.unreachable_at = Some(Instant::now());
            }
        }
        result
    }
    /// Finds out how the source can be read. A link the host turns down, such as a saved one
    /// that ran out, is replaced by a fresh one: the first that can be read in ranges and has
    /// the size the addon states, else the first with ranges, else the first without.
    async fn probe(self: &Arc<Self>) -> Result<Mode, MediaError> {
        let refused = match self.probe_source(&self.original, true).await {
            Err(error) if error.link_refused() && self.resolver().is_some() => error,
            result => return result.map(|answer| self.take(answer)),
        };
        lock(&self.state).resolves.push_back(Instant::now());
        let deadline = Instant::now() + REFRESH_LIMIT;
        let expected = lock(&self.state).expected_size;
        // Kept outside the search, which the deadline may end before it has tried every link.
        let (mut resized, mut whole) = (None, None);
        let search = async {
            let mut candidates = self.candidates().await.ok()?;
            candidates.retain(|candidate| *candidate != self.original);
            for (tried, candidate) in candidates.iter().enumerate() {
                let share = share(deadline, tried + 1 == candidates.len());
                let Ok(Ok(answer)) =
                    tokio::time::timeout(share, self.probe_source(candidate, false)).await
                else {
                    continue;
                };
                match &answer {
                    Answer::Ranged { response, total }
                        if is_page(&response.headers, Some(*total)) => {}
                    Answer::Ranged { total, .. } if expected.is_none_or(|size| size == *total) => {
                        return Some(answer);
                    }
                    Answer::Ranged { .. } => {
                        resized.get_or_insert(answer);
                    }
                    Answer::Whole { page: true, .. } => {}
                    Answer::Whole { .. } => {
                        whole.get_or_insert(answer);
                    }
                }
            }
            None
        };
        let found = tokio::select! {
            _ = cancelled(self.stop_signal.subscribe()) => return Err(MediaError::Closed),
            found = tokio::time::timeout_at(deadline, search) => found.ok().flatten(),
        };
        found
            .or(resized)
            .or(whole)
            .map(|answer| self.take(answer))
            .ok_or(refused)
    }
    /// Plays from the source that gave `answer`.
    fn take(self: &Arc<Self>, answer: Answer) -> Mode {
        let mut state = lock(&self.state);
        match answer {
            Answer::Ranged { response, total } => {
                state.size = Some(total);
                state.source = response.final_source.clone();
                state.validator = media_validator(&response.headers);
                state.content_type = header(&response.headers, "content-type")
                    .unwrap_or("application/octet-stream")
                    .to_owned();
                state.mode = Some(Mode::Ranged);
                state.error = None;
                state.unreachable_at = None;
                drop(state);
                self.chunk(0, Some(response));
                Mode::Ranged
            }
            Answer::Whole { source, .. } => {
                state.source = source;
                state.mode = Some(Mode::Passthrough);
                Mode::Passthrough
            }
        }
    }
    async fn probe_source(
        &self,
        source: &MediaSource,
        throttle_session: bool,
    ) -> Result<Answer, MediaError> {
        let attempts = if throttle_session { 0..=6 } else { 0..=0 };
        for attempt in attempts {
            if throttle_session {
                self.cooldown().await?;
            }
            let response = self
                .request(source.clone(), 0, CHUNK_BYTES - 1, Duration::from_secs(90))
                .await?;
            if matches!(response.status, 429 | 503) {
                // A busy host is left alone until someone presses Play.
                if throttle_session && !self.preloading() {
                    self.throttle(header(&response.headers, "retry-after"));
                    if attempt == 6 {
                        return Err(MediaError::Status(response.status));
                    }
                    continue;
                }
                return Err(MediaError::Status(response.status));
            }
            if response.status == 206 {
                let range = validate_media_range(&response.headers, 0, CHUNK_BYTES - 1, None)?;
                return Ok(Answer::Ranged {
                    response,
                    total: range.total,
                });
            }
            if (200..300).contains(&response.status) {
                return Ok(Answer::Whole {
                    source: source.clone(),
                    page: is_page(&response.headers, None),
                });
            }
            return Err(MediaError::Status(response.status));
        }
        Err(MediaError::Transport)
    }
    /// Loads the first chunk and the last, which holds the index of most films, and unless the
    /// film resumes further in, the two after the first.
    pub async fn warm(self: &Arc<Self>, resuming: bool) -> MediaWarmResult {
        match self.prepare().await {
            Ok(Mode::Ranged) => {
                let last = lock(&self.state).size.unwrap_or(1).div_ceil(CHUNK_BYTES) - 1;
                let opening = if resuming { 1 } else { 3 };
                for index in 1..opening.min(last + 1) {
                    self.chunk(index, None);
                }
                if last >= opening {
                    let session = self.clone();
                    self.spawn(async move {
                        loop {
                            if session.stopped() { return; }
                            let capacity = session.capacity.notified();
                            let pending = { let state = lock(&session.state); state.chunks.values().filter(|chunk| chunk.running.load(std::sync::atomic::Ordering::SeqCst)).count() };
                            if pending < lock(&session.state).parallel() { session.chunk(last, None); return; }
                            tokio::select! { _ = cancelled(session.stop_signal.subscribe()) => return, _ = capacity => {} }
                        }
                    });
                }
                MediaWarmResult {
                    ready: true,
                    error: None,
                    unreachable: false,
                }
            }
            Ok(Mode::Passthrough) => MediaWarmResult {
                ready: true,
                error: None,
                unreachable: false,
            },
            Err(error) => MediaWarmResult {
                ready: false,
                error: Some(error),
                unreachable: self.unreachable(),
            },
        }
    }
}
