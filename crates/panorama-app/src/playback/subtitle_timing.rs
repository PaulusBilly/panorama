//! Repairs the timing of an addon's subtitle by the film's own, when the viewer asks.
//!
//! mpv keeps the addon's file as it came and is given a corrected copy beside it. Only this
//! module knows of the copies: everything else sees the original, selected, whichever of the
//! two shows. Times and text are never logged.
use crate::{routes::player::subtitles::language_id, services::Job};
use futures::FutureExt;
use panorama_core::{
    addons::SubtitleSource,
    media::fetch::{MediaFetch, MediaSource, small_file},
    subtitle_sync::{
        Document, MAX_BYTES, Reason, Verdict, align,
        embedded::{EmbeddedTrack, Unreadable, reference},
    },
    torrent::CancellationToken,
};
use panorama_mpv::{MpvError, Player, Track, TrackKind};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    time::Duration,
};

/// How long the subtitle may take to download.
const DOWNLOAD: Duration = Duration::from_secs(20);

/// Where the repair of one subtitle stands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Timing {
    Checking,
    /// The corrected copy shows in its place.
    Fixed,
    /// It matches the film as it is.
    Right,
    Unfixed(Why),
}

/// Why a subtitle was left as it is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Why {
    /// The part of the film that says when its own subtitles show couldn't be downloaded.
    Unread,
    /// The film has no subtitles of its own to go by, or this source can't be read for them.
    NoReference,
    /// The subtitle could not be downloaded, or mpv would not take the corrected copy.
    Load,
    /// Its format can't be given other times.
    Format,
    /// Nothing says for sure how it should move.
    Unsure,
}

/// What this module asks of mpv.
pub(super) trait Deck {
    fn select(&self, id: Option<i64>) -> Result<(), MpvError>;
    /// Returns the source the added track will carry.
    fn add(&self, text: &[u8], title: &str, lang: &str) -> Result<u64, MpvError>;
    fn remove(&self, id: i64) -> Result<(), MpvError>;
}

impl Deck for Player {
    fn select(&self, id: Option<i64>) -> Result<(), MpvError> {
        self.set_subtitle_track(id)
    }
    fn add(&self, text: &[u8], title: &str, lang: &str) -> Result<u64, MpvError> {
        self.add_subtitle_text(text, title, lang)
    }
    fn remove(&self, id: i64) -> Result<(), MpvError> {
        self.remove_subtitle(id)
    }
}

/// A comparison under way. Dropping it stops the download and the search.
pub(super) struct Check {
    job: Job<Result<Vec<u8>, Timing>>,
    stop: CancellationToken,
}

impl Drop for Check {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Check {
    /// Must be called on the runtime.
    pub(super) fn start<F>(
        fetch: impl FnOnce() -> Option<Box<dyn MediaFetch>> + Send + 'static,
        file: SubtitleSource,
        own: F,
    ) -> Self
    where
        F: Future<Output = Result<Vec<EmbeddedTrack>, Unreadable>> + Send + 'static,
    {
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        Self {
            job: Job(tokio::spawn(correct(fetch, file, own, stopped))),
            stop,
        }
    }
}

/// The subtitle with its times corrected by the film's own.
async fn correct(
    fetch: impl FnOnce() -> Option<Box<dyn MediaFetch>>,
    file: SubtitleSource,
    own: impl Future<Output = Result<Vec<EmbeddedTrack>, Unreadable>>,
    stop: CancellationToken,
) -> Result<Vec<u8>, Timing> {
    let unfixed = |why| move || Timing::Unfixed(why);
    let tracks = own.await.map_err(|why| {
        Timing::Unfixed(match why {
            Unreadable::NotHeld => Why::Unread,
            _ => Why::NoReference,
        })
    })?;
    let lang = language_id(Some(&file.lang), None);
    let same = |other: &str| lang.is_some() && language_id(Some(other), None) == lang;
    // Another language's lines will do: the viewer asked, sees the result and can undo it.
    let (film, _) = reference(&tracks, same).ok_or_else(unfixed(Why::NoReference))?;
    let film = film.cues.clone();
    let source = MediaSource::new(file.url.as_str()).map_err(|_| Timing::Unfixed(Why::Load))?;
    let fetch = fetch().ok_or_else(unfixed(Why::Load))?;
    let bytes = small_file(fetch.as_ref(), source, MAX_BYTES, DOWNLOAD)
        .await
        .map_err(|_| Timing::Unfixed(Why::Load))?;
    tokio::task::spawn_blocking(move || {
        let subject = Document::parse(bytes).map_err(|_| Timing::Unfixed(Why::Format))?;
        match align(&film, subject.track(), &|| stop.is_cancelled()) {
            Verdict::Aligned { map, .. } => Ok(subject.retime(&map)),
            Verdict::AlreadyRight => Err(Timing::Right),
            Verdict::Unsure(Reason::SparseReference) => Err(Timing::Unfixed(Why::NoReference)),
            Verdict::Unsure(_) => Err(Timing::Unfixed(Why::Unsure)),
        }
    })
    .await
    .unwrap_or(Err(Timing::Unfixed(Why::Unsure)))
}

enum Repair {
    Checking(SubtitleSource, Check),
    /// The copy with this source is on its way into mpv.
    Loading(u64),
    /// mpv has the copy, as this track.
    Fixed {
        source: u64,
        track: i64,
    },
}

/// The repairs of one loaded file, by the original's track id.
#[derive(Default)]
pub(super) struct Timings {
    /// The addons' files, by the source their tracks carry.
    files: HashMap<u64, SubtitleSource>,
    /// Which source each added track has.
    sources: HashMap<i64, u64>,
    /// The track the viewer picked, never a copy.
    chosen: Option<i64>,
    delay: f64,
    repairs: HashMap<i64, Repair>,
    /// Every copy ever made, so none is taken for an addon's file.
    copies: HashSet<u64>,
    /// Copies undone before mpv had them, to take off once they show up.
    unwanted: HashSet<u64>,
    news: Vec<(i64, Option<Timing>)>,
}

impl Timings {
    /// An addon's file was handed to mpv.
    pub(super) fn added(&mut self, source: u64, file: SubtitleSource) {
        self.files.insert(source, file);
    }

    /// What changed since the last call; `None` for a subtitle back to how it came.
    pub(super) fn news(&mut self) -> Vec<(i64, Option<Timing>)> {
        std::mem::take(&mut self.news)
    }

    /// Shows a track, or its corrected copy if it has one.
    pub(super) fn select(&mut self, deck: &impl Deck, id: Option<i64>) -> Result<(), MpvError> {
        self.chosen = id;
        deck.select(id.map(|id| match self.repairs.get(&id) {
            Some(Repair::Fixed { track, .. }) => *track,
            _ => id,
        }))
    }

    /// Compares the track that shows with the film. `check` starts the work.
    pub(super) fn check(
        &mut self,
        deck: &impl Deck,
        id: i64,
        check: impl FnOnce(SubtitleSource) -> Option<Check>,
    ) {
        self.stop_pending(deck);
        self.undo(deck, id);
        self.chosen = Some(id);
        let file = self.sources.get(&id).and_then(|at| self.files.get(at));
        let Some(file) = file.cloned() else {
            self.news.push((id, Some(Timing::Unfixed(Why::Load))));
            return;
        };
        let Some(work) = check(file.clone()) else {
            self.news
                .push((id, Some(Timing::Unfixed(Why::NoReference))));
            return;
        };
        self.repairs.insert(id, Repair::Checking(file, work));
        self.news.push((id, Some(Timing::Checking)));
    }

    /// Puts a subtitle back to how it came, or stops looking.
    pub(super) fn undo(&mut self, deck: &impl Deck, id: i64) {
        match self.repairs.remove(&id) {
            Some(Repair::Loading(source)) => {
                self.unwanted.insert(source);
            }
            Some(Repair::Fixed { track, .. }) => {
                if self.chosen == Some(id) {
                    let _ = deck.select(Some(id));
                }
                let _ = deck.remove(track);
            }
            Some(Repair::Checking(..)) | None => {}
        }
        self.news.push((id, None));
    }

    fn stop_pending(&mut self, deck: &impl Deck) {
        let pending: Vec<i64> = self
            .repairs
            .iter()
            .filter(|(_, repair)| !matches!(repair, Repair::Fixed { .. }))
            .map(|(id, _)| *id)
            .collect();
        for id in pending {
            self.undo(deck, id);
        }
    }

    /// The viewer's own delay. Moving it takes over from a repair that hasn't landed.
    pub(super) fn delay(&mut self, deck: &impl Deck, seconds: f64) {
        if self.delay != seconds {
            self.delay = seconds;
            self.stop_pending(deck);
        }
    }

    /// Hands a finished correction to mpv.
    pub(super) fn poll(&mut self, deck: &impl Deck) {
        let done = self.repairs.iter_mut().find_map(|(id, repair)| {
            let Repair::Checking(file, check) = repair else {
                return None;
            };
            let outcome = (&mut check.job.0).now_or_never()?;
            Some((*id, file.clone(), outcome))
        });
        let Some((id, file, outcome)) = done else {
            return;
        };
        self.repairs.remove(&id);
        let result = outcome
            .unwrap_or(Err(Timing::Unfixed(Why::Unsure)))
            .and_then(|mut text| {
                // mpv only tells copies apart by what is in them, and one of the same subtitle
                // may still be on its way out.
                text.extend(std::iter::repeat_n(b'\n', self.copies.len() + 1));
                deck.add(&text, &file.addon, &file.lang)
                    .map_err(|_| Timing::Unfixed(Why::Load))
            });
        match result {
            Ok(source) => {
                self.copies.insert(source);
                self.repairs.insert(id, Repair::Loading(source));
            }
            Err(timing) => self.news.push((id, Some(timing))),
        }
    }

    /// Whether the file mpv could not add is a copy, which no one else should hear about.
    pub(super) fn failed(&mut self, source: u64) -> bool {
        let of = self
            .repairs
            .iter()
            .find(|(_, repair)| matches!(repair, Repair::Loading(at) if *at == source))
            .map(|(id, _)| *id);
        if let Some(id) = of {
            self.repairs.remove(&id);
            self.news.push((id, Some(Timing::Unfixed(Why::Load))));
        }
        self.copies.contains(&source)
    }

    /// Shows copies that finished loading, and returns the tracks as everyone else sees them.
    pub(super) fn tracks(&mut self, deck: &impl Deck, tracks: Vec<Track>) -> Vec<Track> {
        let copies = &self.copies;
        let (copies, mut tracks): (Vec<_>, Vec<_>) = tracks
            .into_iter()
            .partition(|track| track.source.is_some_and(|source| copies.contains(&source)));
        self.sources = tracks
            .iter()
            .filter(|track| track.kind == TrackKind::Subtitle && track.external)
            .filter_map(|track| Some((track.id, track.source?)))
            .collect();
        for copy in copies {
            let Some(source) = copy.source else {
                continue;
            };
            if self.unwanted.remove(&source) {
                let _ = deck.remove(copy.id);
                continue;
            }
            let of = self.repairs.iter_mut().find(|(_, repair)| {
                matches!(repair, Repair::Loading(at) | Repair::Fixed { source: at, .. } if *at == source)
            });
            let Some((&id, repair)) = of else {
                continue;
            };
            if matches!(repair, Repair::Loading(_)) {
                *repair = Repair::Fixed {
                    source,
                    track: copy.id,
                };
                if self.chosen == Some(id) {
                    let _ = deck.select(Some(copy.id));
                }
                self.news.push((id, Some(Timing::Fixed)));
            }
            if copy.selected
                && let Some(original) = tracks
                    .iter_mut()
                    .find(|track| track.kind == TrackKind::Subtitle && track.id == id)
            {
                original.selected = true;
            }
        }
        tracks
    }
}

#[cfg(test)]
#[path = "subtitle_timing_tests.rs"]
mod tests;
