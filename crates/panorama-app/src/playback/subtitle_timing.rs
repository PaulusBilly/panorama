//! Repairs the timing of an addon's subtitle by the film's own, when the viewer asks.
//!
//! mpv keeps the addon's file as it came and is given a corrected copy beside it. Only this
//! module knows of the copies: everything else sees the original, selected, whichever of the
//! two shows. Times and text are never logged.
use super::{
    subtitle_files::{Fetch, Held, download},
    subtitle_render::SubtitleSetup,
};
use crate::{routes::player::subtitles::language_id, services::Job};
use futures::FutureExt;
use panorama_core::{
    addons::SubtitleSource,
    subtitle_sync::{
        Confidence, CueTrack, Document, Fingerprint, Rate, Reason, RepairKey, Repairs, TimingMap,
        Verdict, align,
        embedded::{EmbeddedTrack, Unreadable, references},
        language,
    },
    torrent::CancellationToken,
};
use panorama_mpv::{MpvError, Track, TrackKind};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    future::Future,
    sync::{Arc, Mutex, PoisonError},
};

/// Most corrected subtitles kept as they came, to correct again without a download.
const TEXTS: usize = 8;

/// Where the repair of one subtitle stands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Timing {
    Checking,
    /// The corrected copy shows in its place.
    Fixed(Change),
    /// It matches the film as it is.
    Right,
    Unfixed(Why),
}

/// What a correction did, in short.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    /// The first line moved by this much, later or (below zero) earlier. With another `speed`
    /// the rest moved by more or less.
    Moved { millis: i64, speed: bool },
    /// It moved by different amounts on each side of this many cuts.
    Cuts(usize),
}

impl Change {
    fn of(map: &TimingMap, subject: &CueTrack) -> Self {
        if let cuts @ 1.. = map.segments().len() - 1 {
            return Self::Cuts(cuts);
        }
        let first = subject.cues()[0].span;
        let moved = map.place(&[first])[0].start.0 - first.start.0;
        Self::Moved {
            millis: moved / 1_000,
            speed: map.segments()[0].rate != Rate::ONE,
        }
    }
}

/// Why a subtitle was left as it is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Why {
    /// The part of the film that says when its own subtitles show couldn't be downloaded.
    Unread,
    /// The film has no subtitles of its own to go by, or this source can't be read for them.
    NoReference,
    /// The subtitle could not be downloaded, or mpv could not load the corrected copy.
    Load,
    /// Its format can't be given other times, or mpv doesn't recognise it with them.
    Format,
    /// There is too little dialogue, in it or in what it was compared with, to be sure.
    TooLittle,
    /// Nothing says for sure how it should move.
    Unsure,
}

/// What this module asks of mpv.
pub(super) trait Deck {
    fn select(&self, id: Option<i64>) -> Result<(), MpvError>;
    /// Returns the source the added track will carry.
    fn add(&self, text: &[u8], title: &str, lang: &str) -> Result<u64, MpvError>;
    fn remove(&self, id: i64) -> Result<(), MpvError>;
    /// mpv is done with the file this source names.
    fn forget(&self, _source: u64) {}
}

/// Confirmed corrections, kept for as long as the app runs.
#[derive(Default)]
pub(super) struct History {
    repairs: Repairs,
    /// The corrected subtitles as they came, by the source everyone knows them by.
    texts: VecDeque<(u64, Held)>,
}

pub(super) type SharedHistory = Arc<Mutex<History>>;

/// The subtitle `source` names, if it was corrected before: its link may not work again.
pub(super) fn text_of(history: &SharedHistory, source: u64) -> Option<Held> {
    let history = history.lock().unwrap_or_else(PoisonError::into_inner);
    let mut texts = history.texts.iter();
    texts
        .find(|(of, _)| *of == source)
        .map(|(_, held)| held.clone())
}

/// The corrections made for the film that plays.
#[derive(Clone)]
pub(super) struct Known {
    pub(super) history: SharedHistory,
    pub(super) film: Fingerprint,
}

impl Known {
    fn repairs<T>(&self, held: &Held, ask: impl FnOnce(&mut Repairs, RepairKey) -> T) -> T {
        let mut history = self.history.lock().unwrap_or_else(PoisonError::into_inner);
        ask(&mut history.repairs, RepairKey::new(self.film, held.digest))
    }

    fn confirm(&self, source: Option<u64>, fix: &Fix) {
        self.repairs(&fix.held, |repairs, key| {
            repairs.confirm(key, fix.map.clone());
        });
        let Some(source) = source else {
            return;
        };
        let mut history = self.history.lock().unwrap_or_else(PoisonError::into_inner);
        history.texts.retain(|(of, _)| *of != source);
        if history.texts.len() == TEXTS {
            history.texts.pop_front();
        }
        history.texts.push_back((source, fix.held.clone()));
    }
}

/// An addon's subtitle as it is before any correction.
#[derive(Clone)]
pub(super) struct Original {
    pub(super) file: SubtitleSource,
    /// What was downloaded of it, which is then never asked for again.
    held: Option<Held>,
    /// How it was corrected for this film before.
    map: Option<TimingMap>,
}

impl From<SubtitleSource> for Original {
    fn from(file: SubtitleSource) -> Self {
        Self {
            file,
            held: None,
            map: None,
        }
    }
}

/// How a subtitle was corrected, and from what.
#[derive(Clone)]
struct Fix {
    change: Change,
    held: Held,
    map: TimingMap,
}

/// A corrected copy, not yet in mpv.
struct Repaired {
    text: Vec<u8>,
    fix: Fix,
}

impl Repaired {
    fn new(subject: &Document, held: Held, map: TimingMap) -> Self {
        Self {
            text: subject.retime(&map),
            fix: Fix {
                change: Change::of(&map, subject.track()),
                held,
                map,
            },
        }
    }
}

/// A comparison under way. Dropping it stops the download and the search.
pub(super) struct Check {
    job: Job<Result<Repaired, Timing>>,
    stop: CancellationToken,
}

impl Drop for Check {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Check {
    /// Must be called on the runtime. `fetch` is what downloads the subtitle if that is still
    /// needed, and `own` reads the film's.
    pub(super) fn start(
        fetch: impl Future<Output = Fetch> + Send + 'static,
        original: Original,
        own: impl Future<Output = Result<Vec<EmbeddedTrack>, Unreadable>> + Send + 'static,
    ) -> Self {
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        Self {
            job: Job(tokio::spawn(correct(fetch, original, own, stopped))),
            stop,
        }
    }

    /// Makes a correction again that was made before.
    fn again(held: Held, map: TimingMap) -> Self {
        Self {
            job: Job(tokio::spawn(again(held, map))),
            stop: CancellationToken::new(),
        }
    }
}

/// One code for a language, however an addon or a film names it.
fn spoken(tag: &str) -> Option<String> {
    language(tag).or_else(|| Some(language_id(Some(tag), None)?.code().to_owned()))
}

/// The subtitle with its times corrected by the film's own.
async fn correct(
    fetch: impl Future<Output = Fetch>,
    original: Original,
    own: impl Future<Output = Result<Vec<EmbeddedTrack>, Unreadable>>,
    stop: CancellationToken,
) -> Result<Repaired, Timing> {
    let Original { file, held, map } = original;
    let held = match (held, map) {
        (Some(held), Some(map)) => return again(held, map).await,
        (held, _) => held,
    };
    let lang = spoken(&file.lang);
    // Another language's lines will do: the viewer asked, sees the result and can undo it.
    let films = async {
        let tracks = own.await.map_err(|why| match why {
            Unreadable::NotHeld => Why::Unread,
            _ => Why::NoReference,
        })?;
        let same = |other: &str| lang.is_some() && spoken(other) == lang;
        let films: Vec<CueTrack> = references(&tracks, same)
            .into_iter()
            .map(|(track, _)| track.cues.clone())
            .collect();
        if films.is_empty() {
            return Err(Why::NoReference);
        }
        Ok(films)
    };
    let text = async {
        if let Some(held) = held {
            return Ok(held);
        }
        let fetch = fetch.await.ok_or(Why::Load)?;
        let text = download(fetch.as_ref(), file.url.as_str()).await;
        text.map_err(|_| Why::Load)
    };
    // Side by side, and neither is waited for once the other has failed.
    let (films, held) = tokio::try_join!(films, text).map_err(Timing::Unfixed)?;
    tokio::task::spawn_blocking(move || retimed(&films, held, &|| stop.is_cancelled()))
        .await
        .unwrap_or(Err(Timing::Unfixed(Why::Unsure)))
}

/// The subtitle with its times corrected as they were before.
async fn again(held: Held, map: TimingMap) -> Result<Repaired, Timing> {
    tokio::task::spawn_blocking(move || {
        let subject = read(&held)?;
        Ok(Repaired::new(&subject, held, map))
    })
    .await
    .unwrap_or(Err(Timing::Unfixed(Why::Unsure)))
}

fn read(held: &Held) -> Result<Document, Timing> {
    Document::parse(held.bytes.to_vec()).map_err(|_| Timing::Unfixed(Why::Format))
}

/// The subtitle with its times corrected by the first of `films` that says for sure how.
fn retimed(films: &[CueTrack], held: Held, stop: &dyn Fn() -> bool) -> Result<Repaired, Timing> {
    let subject = read(&held)?;
    let mut why = Why::TooLittle;
    for film in films {
        match align(film, subject.track(), stop) {
            // Too little of the film was compared: a cut in the rest would go unseen.
            Verdict::Aligned {
                confidence: Confidence::Provisional,
                ..
            }
            | Verdict::Unsure(
                Reason::TooLittle | Reason::SparseSubtitle | Reason::SparseReference,
            ) => {}
            Verdict::Unsure(_) => why = Why::Unsure,
            Verdict::Aligned { map, .. } => return Ok(Repaired::new(&subject, held, map)),
            Verdict::AlreadyRight => return Err(Timing::Right),
        }
    }
    Err(Timing::Unfixed(why))
}

enum Repair {
    Checking {
        file: SubtitleSource,
        check: Check,
        /// The viewer asked for it, and so hears how it goes.
        asked: bool,
    },
    /// The copy with this source is on its way into mpv. `asked` as above.
    Loading { source: u64, fix: Fix, asked: bool },
    /// mpv has the copy, as this track.
    Fixed { source: u64, track: i64, fix: Fix },
}

/// The repairs of one loaded file, by the original's track id.
#[derive(Default)]
pub(super) struct Timings {
    /// The addons' files, by the source everyone knows them by.
    files: HashMap<u64, Original>,
    /// That source, for each file mpv was given another address of.
    served: HashMap<u64, u64>,
    /// Which source each added track has.
    sources: HashMap<i64, u64>,
    /// The track the viewer picked, never a copy.
    chosen: Option<i64>,
    repairs: HashMap<i64, Repair>,
    /// Every copy ever made, so none is taken for an addon's file.
    copies: HashSet<u64>,
    /// Copies undone before mpv had them, to take off once they show up.
    unwanted: HashSet<u64>,
    news: Vec<(i64, Option<Timing>)>,
    /// What was corrected before, once it is known which film plays.
    known: Option<Known>,
    /// Tracks the viewer put back or timed by hand, which are only corrected when asked.
    by_hand: HashSet<i64>,
    /// Tracks looked up in `known`.
    looked_up: HashSet<i64>,
}

impl Timings {
    /// mpv was given the address of an addon's file.
    pub(super) fn added(&mut self, source: u64, file: SubtitleSource) {
        self.files.insert(source, file.into());
    }

    /// mpv was given `held`, what was downloaded of an addon's file, as `source`. Everyone else
    /// goes on knowing it as `original`, the same on every machine in a party.
    pub(super) fn serving(
        &mut self,
        source: u64,
        original: u64,
        file: SubtitleSource,
        held: Option<Held>,
    ) {
        if source != original {
            self.served.insert(source, original);
        }
        let map = None;
        self.files.insert(original, Original { file, held, map });
    }

    /// The source everyone knows a file by that mpv calls `source`.
    pub(super) fn original(&self, source: u64) -> u64 {
        self.served.get(&source).copied().unwrap_or(source)
    }

    /// It turned out which film plays, so what was corrected before may be again.
    pub(super) fn recognise(&mut self, known: Known) {
        for (id, repair) in &self.repairs {
            if let Repair::Fixed { fix, .. } = repair {
                known.confirm(self.sources.get(id).copied(), fix);
            }
        }
        self.known = Some(known);
        for id in &self.by_hand {
            self.decline(*id);
        }
    }

    /// The addon's file behind a track, with all that is known of it.
    fn original_of(&self, id: i64) -> Option<Original> {
        let source = self.sources.get(&id)?;
        let mut original = self.files.get(source)?.clone();
        if let Some(known) = &self.known {
            let held = original.held.take();
            original.held = held.or_else(|| text_of(&known.history, *source));
        }
        Some(original)
    }

    /// The viewer decided on this track's timing: it stays so, now and when the film is opened
    /// again, until they ask.
    fn leave_to_viewer(&mut self, id: i64) {
        self.by_hand.insert(id);
        self.decline(id);
    }

    /// Notes that for the next time, if it is known yet which film plays.
    fn decline(&self, id: i64) {
        let held = self.original_of(id).and_then(|original| original.held);
        if let (Some(known), Some(held)) = (&self.known, held) {
            known.repairs(&held, Repairs::decline);
        }
    }

    /// Corrects the track that shows as it was before, without a word until that shows.
    fn restore(&mut self) {
        let (Some(id), Some(known)) = (self.chosen, &self.known) else {
            return;
        };
        if self.repairs.contains_key(&id)
            || self.by_hand.contains(&id)
            || self.looked_up.contains(&id)
        {
            return;
        }
        let Some(Original { file, held, .. }) = self.original_of(id) else {
            return;
        };
        let found = held.and_then(|held| {
            let map = known.repairs(&held, Repairs::unasked)?;
            Some((held, map))
        });
        self.looked_up.insert(id);
        if let Some((held, map)) = found {
            let check = Check::again(held, map);
            let asked = false;
            self.repairs
                .insert(id, Repair::Checking { file, check, asked });
        }
    }

    /// A comparison runs, whose end nothing announces.
    pub(super) fn checking(&self) -> bool {
        (self.repairs.values()).any(|repair| matches!(repair, Repair::Checking { .. }))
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
        check: impl FnOnce(Original) -> Option<Check>,
    ) {
        self.stop_pending(deck);
        self.put_back(deck, id);
        self.chosen = Some(id);
        self.by_hand.remove(&id);
        let Some(mut original) = self.original_of(id) else {
            self.news.push((id, Some(Timing::Unfixed(Why::Load))));
            return;
        };
        if let (Some(known), Some(held)) = (&self.known, &original.held) {
            original.map = known.repairs(held, Repairs::asked);
        }
        let file = original.file.clone();
        let Some(check) = check(original) else {
            self.news
                .push((id, Some(Timing::Unfixed(Why::NoReference))));
            return;
        };
        let asked = true;
        self.repairs
            .insert(id, Repair::Checking { file, check, asked });
        self.news.push((id, Some(Timing::Checking)));
    }

    /// The viewer puts a subtitle back to how it came, or stops looking.
    pub(super) fn undo(&mut self, deck: &impl Deck, id: i64) {
        self.put_back(deck, id);
        self.leave_to_viewer(id);
    }

    fn put_back(&mut self, deck: &impl Deck, id: i64) {
        match self.repairs.remove(&id) {
            Some(Repair::Loading { source, .. }) => {
                self.unwanted.insert(source);
            }
            Some(Repair::Fixed { source, track, .. }) => {
                if self.chosen == Some(id) {
                    let _ = deck.select(Some(id));
                }
                let _ = deck.remove(track);
                deck.forget(source);
            }
            Some(Repair::Checking { .. }) | None => {}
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
            self.put_back(deck, id);
        }
    }

    /// A viewer who moves the delay takes over from a repair that hasn't landed. One that only
    /// changed because another track shows says nothing about it.
    pub(super) fn set_up(&mut self, deck: &impl Deck, setup: &SubtitleSetup) {
        if setup.delay_moved {
            self.stop_pending(deck);
            if let Some(id) = self.chosen {
                self.leave_to_viewer(id);
            }
        }
    }

    /// Hands a finished correction to mpv, and starts one that was made before. Must be called on
    /// the runtime.
    pub(super) fn poll(&mut self, deck: &impl Deck) {
        self.land(deck);
        self.restore();
    }

    fn land(&mut self, deck: &impl Deck) {
        let done = self.repairs.iter_mut().find_map(|(id, repair)| {
            let Repair::Checking { file, check, asked } = repair else {
                return None;
            };
            let outcome = (&mut check.job.0).now_or_never()?;
            Some((*id, file.clone(), *asked, outcome))
        });
        let Some((id, file, asked, outcome)) = done else {
            return;
        };
        self.repairs.remove(&id);
        let result = outcome
            .unwrap_or(Err(Timing::Unfixed(Why::Unsure)))
            .and_then(|Repaired { mut text, fix }| {
                // mpv only tells copies apart by what is in them, and one of the same subtitle
                // may still be on its way out.
                text.extend(std::iter::repeat_n(b'\n', self.copies.len() + 1));
                match deck.add(&text, &file.addon, &file.lang) {
                    Ok(source) => Ok((source, fix)),
                    Err(MpvError::InvalidArgument) => Err(Timing::Unfixed(Why::Format)),
                    Err(_) => Err(Timing::Unfixed(Why::Load)),
                }
            });
        match result {
            Ok((source, fix)) => {
                self.copies.insert(source);
                self.repairs
                    .insert(id, Repair::Loading { source, fix, asked });
            }
            Err(timing) if asked => self.news.push((id, Some(timing))),
            Err(_) => {}
        }
    }

    /// Whether the file mpv could not add is a copy, which no one else should hear about.
    pub(super) fn failed(&mut self, deck: &impl Deck, source: u64) -> bool {
        deck.forget(source);
        let of = self.repairs.iter().find_map(|(id, repair)| match repair {
            Repair::Loading {
                source: at, asked, ..
            } if *at == source => Some((*id, *asked)),
            _ => None,
        });
        if let Some((id, asked)) = of {
            self.repairs.remove(&id);
            if asked {
                self.news.push((id, Some(Timing::Unfixed(Why::Load))));
            }
        }
        self.copies.contains(&source)
    }

    /// Shows copies that finished loading, and returns the tracks as everyone else sees them.
    pub(super) fn tracks(&mut self, deck: &impl Deck, tracks: Vec<Track>) -> Vec<Track> {
        let copies = &self.copies;
        let (copies, mut tracks): (Vec<_>, Vec<_>) = tracks
            .into_iter()
            .map(|track| Track {
                source: track.source.map(|source| self.original(source)),
                ..track
            })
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
                deck.forget(source);
                continue;
            }
            let of = self.repairs.iter_mut().find(|(_, repair)| {
                matches!(repair, Repair::Loading { source: at, .. } | Repair::Fixed { source: at, .. } if *at == source)
            });
            let Some((&id, repair)) = of else {
                continue;
            };
            if let Repair::Loading { fix, .. } = repair {
                let fix = fix.clone();
                if let Some(known) = &self.known {
                    known.confirm(self.sources.get(&id).copied(), &fix);
                }
                let change = fix.change;
                *repair = Repair::Fixed {
                    source,
                    track: copy.id,
                    fix,
                };
                if self.chosen == Some(id) {
                    let _ = deck.select(Some(copy.id));
                }
                self.news.push((id, Some(Timing::Fixed(change))));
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
