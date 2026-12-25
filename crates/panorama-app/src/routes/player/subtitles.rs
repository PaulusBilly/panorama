//! Language and track choices of the Subtitles panel (`PlayerSubtitlesPopover.tsx`).
use crate::playback::{
    model::Track,
    subtitle_prefs::SubtitlePreferences,
    subtitle_timing::{Change, Timing, Why},
};
use panorama_core::{addons::SubtitleSource, party::TrackKey};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

pub use super::language::{Lang, language_id};

/// The language column's choices.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Choice {
    /// No subtitles.
    Off,
    /// A language.
    Lang(Lang),
}

/// The panel's tabs.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Tab {
    /// Language.
    #[default]
    Languages,
    /// Track.
    Variants,
    /// Appearance.
    Settings,
}

impl Tab {
    /// Position in [`Tab::ALL`].
    pub fn index(self) -> usize {
        self as usize
    }

    /// Every tab in display order with its label.
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::Languages, "Language"),
        (Self::Variants, "Track"),
        (Self::Settings, "Appearance"),
    ];
}

/// A track that names no language is still listed, under [`Lang::UNKNOWN`].
fn track_lang(track: &Track) -> Lang {
    language_id(track.lang.as_deref(), Some(&track.label)).unwrap_or(Lang::UNKNOWN)
}

/// Where a subtitle track comes from, remembered across films.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Source {
    /// Built into the video file.
    Embedded,
    /// An addon's file, by the addon's name.
    Addon(String),
}

impl Source {
    /// An addon's file is named after the addon (its mpv title).
    pub fn of(track: &Track) -> Self {
        if track.external {
            Self::Addon(track.label.clone())
        } else {
            Self::Embedded
        }
    }

    /// The stored form.
    pub fn key(&self) -> String {
        match self {
            Self::Embedded => "embedded".into(),
            Self::Addon(name) => format!("addon:{name}"),
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        match key {
            "embedded" => Some(Self::Embedded),
            _ => key
                .strip_prefix("addon:")
                .filter(|name| !name.is_empty())
                .map(|name| Self::Addon(name.into())),
        }
    }
}

/// Most files loaded for one language at a time, as an addon can offer dozens. Choosing the
/// language again loads as many more.
const PER_LANGUAGE: usize = 8;

/// What the addons offer. Every language is listed, but only the files of those somebody may
/// watch are loaded: an addon can offer hundreds, and mpv holds a connection for each.
#[derive(Clone, Debug, Default)]
struct Offers {
    waiting: Vec<(Lang, SubtitleSource)>,
    langs: Vec<Lang>,
    /// Files sent to be loaded so far.
    sent: HashMap<Lang, usize>,
    /// How many may be, for a language chosen in the panel.
    allowed: HashMap<Lang, usize>,
    /// The files sent, so another answer with the same one doesn't list it twice.
    taken: HashSet<url::Url>,
    /// Files offered after the first was sent, by [`Track::source`]. They are listed, but one
    /// picked by itself stays.
    late: HashSet<u64>,
}

/// The language a file's track will be listed under: mpv titles it after the addon.
fn file_lang(file: &SubtitleSource) -> Lang {
    language_id(Some(&file.lang), Some(&file.addon)).unwrap_or(Lang::UNKNOWN)
}

impl Offers {
    /// List `files`, and queue those not queued or sent before ahead of the rest or after it.
    fn add(&mut self, files: Vec<SubtitleSource>, first: bool) {
        let waiting = std::mem::take(&mut self.waiting);
        let files: Vec<_> = (files.into_iter())
            .map(|file| (file_lang(&file), file))
            .collect();
        for (lang, file) in &files {
            if !self.langs.contains(lang) {
                self.langs.push(*lang);
            }
            let known = self.taken.contains(&file.url)
                || waiting.iter().any(|(_, known)| known.url == file.url);
            if !(self.taken.is_empty() || known) {
                self.late
                    .insert(panorama_mpv::subtitle_source(file.url.as_str()));
            }
        }
        let (ahead, behind) = if first {
            (files, waiting)
        } else {
            (waiting, files)
        };
        let mut seen = self.taken.clone();
        self.waiting = (ahead.into_iter().chain(behind))
            .filter(|(_, file)| seen.insert(file.url.clone()))
            .collect();
    }

    fn is_late(&self, track: &Track) -> bool {
        track
            .source
            .is_some_and(|source| self.late.contains(&source))
    }

    /// Whether `lang` has not had its share yet.
    fn has_room(&self, lang: Lang) -> bool {
        let sent = self.sent.get(&lang).copied().unwrap_or(0);
        sent < self.allowed.get(&lang).copied().unwrap_or(PER_LANGUAGE)
    }

    fn allow_more(&mut self, lang: Lang) {
        let sent = self.sent.get(&lang).copied().unwrap_or(0);
        self.allowed.insert(lang, sent + PER_LANGUAGE);
    }
}

/// A row of the Track column.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackRow {
    /// mpv track id.
    pub id: i64,
    /// The source label, numbered when repeated.
    pub label: String,
    /// The track's own label when it differs from the language name.
    pub description: Option<String>,
    /// Whether mpv has it selected.
    pub selected: bool,
}

/// What the three columns show.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    /// The language rows, "Off" first.
    pub languages: Vec<Choice>,
    /// The highlighted language.
    pub active: Choice,
    /// The active language's tracks.
    pub tracks: Vec<TrackRow>,
    /// The selected track's id.
    pub selected: Option<i64>,
    /// The active language was chosen and its first file is on its way.
    pub loading: bool,
}

impl View {
    /// Keep an active host selection visible even when it is outside the local preferences.
    pub fn for_preferences(mut self, prefs: &SubtitlePreferences) -> Self {
        if prefs.preferred_only
            && let Some(primary) = prefs.language
        {
            let present = self.languages.iter().filter_map(|choice| match *choice {
                Choice::Off => None,
                Choice::Lang(lang) => Some(lang),
            });
            let mut kept = primary.matching(present.clone());
            if let Some(secondary) = prefs.secondary_language {
                kept.extend(secondary.matching(present));
            }
            self.languages.retain(|choice| match *choice {
                Choice::Off => true,
                Choice::Lang(lang) => kept.contains(&lang) || *choice == self.active,
            });
        }
        self
    }
}

/// What the button about a track's timing does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimingAction {
    Match,
    Undo,
    ResetDelay,
}

/// The line about a track's timing, and its button.
pub type TimingLine = (Cow<'static, str>, Option<(&'static str, TimingAction)>);

/// What a correction did, such as "Moved 2.4 s earlier".
fn changed(change: Change) -> Cow<'static, str> {
    match change {
        Change::Cuts(1) => "Adjusted across 1 cut".into(),
        Change::Cuts(cuts) => format!("Adjusted across {cuts} cuts").into(),
        Change::Moved { millis, speed } => {
            let tenths = (millis.unsigned_abs() + 50) / 100;
            let way = if millis < 0 { "earlier" } else { "later" };
            let moved = format!("Moved {}.{} s {way}", tenths / 10, tenths % 10);
            match (tenths, speed) {
                (0, true) => "Speed adjusted".into(),
                (0, false) => "Timing matched to the film.".into(),
                (_, true) => format!("{moved} \u{b7} speed adjusted").into(),
                (_, false) => moved.into(),
            }
        }
    }
}

/// The line about the timing of the addon's track that shows, and its button. `None` when the
/// film has no text subtitles of its own to go by, this source doesn't let them be read
/// (`comparable`), or the track isn't text. `delay` is the viewer's own.
pub fn timing_line(
    tracks: &[Track],
    timing: Option<Timing>,
    comparable: bool,
    delay: f64,
) -> Option<TimingLine> {
    let codec = |track: &Track| {
        let codec = track.codec.as_deref().unwrap_or("").to_ascii_lowercase();
        (
            matches!(codec.as_str(), "subrip" | "srt" | "webvtt"),
            matches!(codec.as_str(), "ass" | "ssa" | "mov_text" | "text"),
        )
    };
    let shown = State::selected(tracks)?;
    let reference = tracks.iter().any(|track| {
        let (plain, styled) = codec(track);
        !track.external && (plain || styled)
    });
    if !comparable || !shown.external || !codec(shown).0 || !reference {
        return None;
    }
    let again = Some(("Try again", TimingAction::Match));
    let (text, button) = match timing {
        None => (
            "Lines too early or too late?",
            Some(("Fix timing", TimingAction::Match)),
        ),
        Some(Timing::Checking) => (
            "Comparing with the film\u{2026}",
            Some(("Cancel", TimingAction::Undo)),
        ),
        Some(Timing::Fixed(change)) => {
            return Some((changed(change), Some(("Undo", TimingAction::Undo))));
        }
        Some(Timing::Right) if delay != 0.0 => (
            "This track matches the film without your delay.",
            Some(("Reset delay", TimingAction::ResetDelay)),
        ),
        Some(Timing::Right) => ("This track already matches the film.", None),
        Some(Timing::Unfixed(Why::Unread)) => ("Couldn\u{2019}t compare just now.", again),
        Some(Timing::Unfixed(Why::Load)) => ("This track couldn\u{2019}t be loaded.", again),
        Some(Timing::Unfixed(Why::NoReference)) => {
            ("This film can\u{2019}t be compared with.", None)
        }
        Some(Timing::Unfixed(Why::Format)) => {
            ("This track\u{2019}s timing can\u{2019}t be changed.", None)
        }
        Some(Timing::Unfixed(Why::TooLittle)) => ("Too little dialogue to match reliably.", None),
        Some(Timing::Unfixed(Why::Unsure)) => ("No clear match. Try another track.", None),
    };
    Some((text.into(), button))
}

/// The delay the viewer set, apart from any correction. One set to make up for a track's own
/// timing would count twice once that track is corrected, so the two are kept side by side.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UserDelay {
    usual: f64,
    /// Set while a corrected track showed, on top of its correction.
    corrected: Option<f64>,
}

impl UserDelay {
    pub fn new(usual: f64) -> Self {
        Self {
            usual,
            corrected: None,
        }
    }

    /// The viewer moved the delay while a track with this `timing` showed.
    pub fn set(&mut self, delay: f64, timing: Option<Timing>) {
        if matches!(timing, Some(Timing::Fixed(_))) {
            self.corrected = Some(delay);
        } else {
            *self = Self::new(delay);
        }
    }

    /// The source changed, and its corrections with it.
    pub fn forget_corrections(&mut self) {
        *self = Self::new(effective_delay(*self, None));
    }
}

/// The delay for a track with this `timing`. A corrected one gets only what was set on top of the
/// correction. Any other gets the viewer's latest delay, wherever they set it: one put back to
/// nothing on a corrected track says nothing about the rest.
pub fn effective_delay(user: UserDelay, timing: Option<Timing>) -> f64 {
    match timing {
        Some(Timing::Fixed(_)) => user.corrected.unwrap_or(0.0),
        _ => user
            .corrected
            .filter(|delay| *delay != 0.0)
            .unwrap_or(user.usual),
    }
}

/// `embeddedSubtitleSourceLabel`.
fn source_label(index: usize, codec: Option<&str>) -> String {
    match codec {
        Some(codec) if !codec.is_empty() => format!("Embedded {} \u{b7} {codec}", index + 1),
        _ => format!("Embedded {}", index + 1),
    }
}

/// Repeated source labels get a " · N" suffix so the rows stay distinguishable (addon tracks
/// often share the addon's name).
pub fn number_repeats(labels: Vec<String>) -> Vec<String> {
    labels
        .iter()
        .enumerate()
        .map(|(index, label)| {
            if labels.iter().filter(|other| *other == label).count() > 1 {
                let seen = labels[..=index]
                    .iter()
                    .filter(|other| *other == label)
                    .count();
                format!("{label} \u{b7} {seen}")
            } else {
                label.clone()
            }
        })
        .collect()
}

/// Session memory of the panel.
#[derive(Clone, Debug, Default)]
pub struct State {
    choice: Option<Choice>,
    /// The choice was restored, not made in the panel, so a track from the remembered
    /// source may still replace it.
    restored: bool,
    /// The track restore last asked mpv for: track lists sent before mpv applies it still
    /// show it off, and asking again would only queue the same command.
    requested: Option<i64>,
    remembered: HashMap<Lang, i64>,
    offers: Offers,
    /// A language chosen before any of its files was loaded. The first to arrive plays.
    awaiting: Option<Lang>,
    /// The languages listed first, as of the panel's opening.
    pinned: Vec<Lang>,
    /// The narrow layout's tab.
    pub tab: Tab,
}

impl State {
    /// Turn on `lang` for tracks that just arrived, unless the viewer chose for this source or
    /// a track was already on. The first track plays until one from the remembered `source`
    /// arrives, unless a slow addon sent it late: that would change subtitles mid-film. Returns
    /// the track to select.
    pub fn restore(
        &mut self,
        primary: Lang,
        secondary: Option<Lang>,
        source: Option<&Source>,
        tracks: &[Track],
    ) -> Option<i64> {
        let started = self.choice.is_some() || Self::selected(tracks).is_some();
        if started && !self.restored {
            return None;
        }
        let closest = |lang: Lang| {
            let present = lang.matching(tracks.iter().map(track_lang));
            present.first().copied()
        };
        let lang = closest(primary).or_else(|| closest(secondary?))?;
        let mut candidates = tracks.iter().filter(|track| {
            track_lang(track) == lang && !(self.restored && self.offers.is_late(track))
        });
        let preferred = candidates
            .clone()
            .find(|track| source.is_some_and(|source| Source::of(track) == *source));
        let target = if self.restored && self.choice == Some(Choice::Lang(lang)) {
            preferred?
        } else {
            preferred.or_else(|| candidates.next())?
        };
        self.choice = Some(Choice::Lang(lang));
        self.restored = true;
        if target.selected || self.requested == Some(target.id) {
            return None;
        }
        self.requested = Some(target.id);
        Some(target.id)
    }

    /// List the addons' files, to be loaded as they are wanted.
    pub fn offer(&mut self, files: Vec<SubtitleSource>) {
        self.offers.add(files, false);
    }

    /// List files that match the very video ahead of the rest. One offered before moves there.
    pub fn offer_first(&mut self, files: Vec<SubtitleSource>) {
        self.offers.add(files, true);
    }

    /// Forget what the addons offered (another video).
    pub fn withdraw(&mut self) {
        self.offers = Offers::default();
    }

    /// The languages to load files of, the likeliest to be shown first: the one chosen here,
    /// the `host`'s, then the preferred ones. Without a preferred language subtitles are off.
    fn wanted(&self, prefs: &SubtitlePreferences, host: Option<&TrackKey>) -> Vec<Lang> {
        let chosen = match self.choice {
            Some(Choice::Lang(lang)) if !self.restored => Some(lang),
            _ => None,
        };
        let host = host.map(|key| {
            language_id(key.language.as_deref(), key.title.as_deref()).unwrap_or(Lang::UNKNOWN)
        });
        let preferred = [prefs.language, prefs.language.and(prefs.secondary_language)];
        let offered = |lang: Lang| lang.matching(self.offers.langs.iter().copied());
        (chosen.into_iter().chain(host))
            .chain(preferred.into_iter().flatten().flat_map(offered))
            .collect()
    }

    /// The place of the file to load next: within a language the very file the host shows, then
    /// those of the remembered addon. The host's file loads even past the language's share.
    fn next_at(&self, prefs: &SubtitlePreferences, host: Option<&TrackKey>) -> Option<usize> {
        let wanted = self.wanted(prefs, host);
        let shown = host.and_then(|key| key.source);
        (self.offers.waiting.iter().enumerate())
            .filter_map(|(at, (lang, file))| {
                let rank = wanted.iter().position(|wanted| wanted == lang)?;
                let hosts = shown.is_some()
                    && shown == Some(panorama_mpv::subtitle_source(file.url.as_str()));
                let remembered =
                    matches!(&prefs.source, Some(Source::Addon(name)) if *name == file.addon);
                (hosts || self.offers.has_room(*lang)).then_some((rank, !hosts, !remembered, at))
            })
            .min()
            .map(|(.., at)| at)
    }

    /// Whether a file somebody may watch has yet to be loaded.
    pub fn has_due(&self, prefs: &SubtitlePreferences, host: Option<&TrackKey>) -> bool {
        self.next_at(prefs, host).is_some()
    }

    /// The next file to load.
    pub fn take_due(
        &mut self,
        prefs: &SubtitlePreferences,
        host: Option<&TrackKey>,
    ) -> Option<SubtitleSource> {
        let (lang, file) = self.offers.waiting.remove(self.next_at(prefs, host)?);
        *self.offers.sent.entry(lang).or_default() += 1;
        self.offers.taken.insert(file.url.clone());
        Some(file)
    }

    /// The track to select once the language chosen without any has one.
    pub fn arrived(&mut self, tracks: &[Track]) -> Option<i64> {
        let lang = self.awaiting?;
        let track = tracks.iter().find(|track| track_lang(track) == lang)?;
        self.awaiting = None;
        Some(track.id)
    }

    /// Nothing is on its way any more, so the language chosen has no subtitles.
    pub fn stop_awaiting(&mut self) {
        self.awaiting = None;
    }

    /// Forget the choice and the remembered tracks (a new source). What the addons offer stays.
    pub fn reset(&mut self) {
        self.choice = None;
        self.restored = false;
        self.requested = None;
        self.awaiting = None;
        self.remembered.clear();
        // The new source gets every file at once.
        self.offers.late.clear();
    }

    /// Whether subtitles are on: the language chosen or restored, before mpv confirms the
    /// track, else whatever mpv has selected.
    pub fn showing(&self, tracks: &[Track]) -> bool {
        match self.choice {
            Some(Choice::Lang(_)) => true,
            Some(Choice::Off) => false,
            None => Self::selected(tracks).is_some(),
        }
    }

    /// List the preferred languages and the one that plays first. Done as the panel opens and
    /// not on each pick, so that rows stay put under the pointer and the keyboard.
    pub fn pin(&mut self, prefs: &SubtitlePreferences, tracks: &[Track]) {
        let playing = match self.view(tracks).active {
            Choice::Lang(lang) => Some(lang),
            Choice::Off => None,
        };
        self.pinned = [prefs.language, prefs.secondary_language, playing]
            .into_iter()
            .flatten()
            .collect();
    }

    fn selected(tracks: &[Track]) -> Option<&Track> {
        tracks.iter().find(|track| track.selected)
    }

    /// The columns for these tracks.
    pub fn view(&self, tracks: &[Track]) -> View {
        let mut present: Vec<Lang> = vec![];
        let offered = self.offers.langs.iter().copied();
        for lang in tracks.iter().map(track_lang).chain(offered) {
            if !present.contains(&lang) {
                present.push(lang);
            }
        }
        present.sort_by_cached_key(|lang| {
            let pin = self.pinned.iter().position(|pinned| pinned == lang);
            let usual = match *lang {
                Lang::EN => 0,
                Lang::ID => 1,
                Lang::UNKNOWN => 3,
                _ => 2,
            };
            (pin.unwrap_or(self.pinned.len()), usual, lang.name())
        });
        let languages = std::iter::once(Choice::Off)
            .chain(present.into_iter().map(Choice::Lang))
            .collect();
        let selected = Self::selected(tracks);
        let active = self
            .choice
            .or_else(|| selected.map(|track| Choice::Lang(track_lang(track))))
            .unwrap_or(Choice::Off);
        let mut rows = vec![];
        if let Choice::Lang(lang) = active {
            let of_language: Vec<(usize, &Track)> = tracks
                .iter()
                .enumerate()
                .filter(|(_, track)| track_lang(track) == lang)
                .collect();
            // An addon's file is named after the addon (its mpv title); a built-in track by
            // its position in the video.
            let labels = number_repeats(
                of_language
                    .iter()
                    .map(|(index, track)| {
                        if track.external {
                            track.label.clone()
                        } else {
                            source_label(*index, track.codec.as_deref())
                        }
                    })
                    .collect(),
            );
            for ((_, track), label) in of_language.into_iter().zip(labels) {
                rows.push(TrackRow {
                    id: track.id,
                    label,
                    description: Some(track.label.clone())
                        .filter(|text| !track.external && !text.is_empty() && *text != lang.name()),
                    selected: track.selected,
                });
            }
        }
        View {
            languages,
            active,
            tracks: rows,
            selected: selected.map(|track| track.id),
            loading: (self.awaiting).is_some_and(|lang| active == Choice::Lang(lang)),
        }
    }

    /// Pick a language. `Some(command)` is the selection to send: `Some(None)` turns subtitles
    /// off, `Some(Some(id))` selects a track; `None` leaves the selection alone, which goes on
    /// showing until the language's first file has [`arrived`](Self::arrived).
    pub fn choose(&mut self, language: Choice, tracks: &[Track]) -> Option<Option<i64>> {
        let selected = Self::selected(tracks);
        let selected_language = selected.map(track_lang);
        if let (Some(track), Some(lang)) = (selected, selected_language) {
            self.remembered.insert(lang, track.id);
        }
        self.choice = Some(language);
        self.restored = false;
        self.awaiting = None;
        let Choice::Lang(lang) = language else {
            return Some(None);
        };
        self.offers.allow_more(lang);
        if Some(lang) == selected_language {
            return None;
        }
        let candidates: Vec<&Track> = tracks
            .iter()
            .filter(|track| track_lang(track) == lang)
            .collect();
        self.awaiting = candidates.is_empty().then_some(lang);
        let remembered = self.remembered.get(&lang).copied();
        candidates
            .iter()
            .find(|track| Some(track.id) == remembered)
            .or(candidates.first())
            .map(|track| Some(track.id))
    }

    /// Pick a track of the active language.
    pub fn choose_track(&mut self, id: i64, tracks: &[Track]) {
        self.restored = false;
        self.awaiting = None;
        let language = self.view(tracks).active;
        if let Choice::Lang(lang) = language {
            self.remembered.insert(lang, id);
        }
    }
}

#[cfg(test)]
#[path = "subtitles_tests.rs"]
mod tests;
