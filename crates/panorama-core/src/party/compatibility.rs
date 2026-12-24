//! Whether two copies of one film or episode share a timeline, judged from what addons print.
//! Only the same file is certain. Names support a guess, never an automatic choice.
use std::{collections::BTreeSet, fmt};

use super::{
    protocol::is_hidden_char,
    release::{PartyRelease, TorrentRef},
};
use crate::addons::{StreamGroup, StreamSource};

/// An edition whose running time or scene order differs from the others.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Cut {
    Theatrical,
    Extended,
    Directors,
    Final,
    Ultimate,
    Unrated,
    Special,
    Redux,
    Assembly,
    Rogue,
}

impl Cut {
    pub fn name(self) -> &'static str {
        match self {
            Self::Theatrical => "Theatrical",
            Self::Extended => "Extended",
            Self::Directors => "Director\u{2019}s Cut",
            Self::Final => "Final Cut",
            Self::Ultimate => "Ultimate",
            Self::Unrated => "Unrated",
            Self::Special => "Special Edition",
            Self::Redux => "Redux",
            Self::Assembly => "Assembly Cut",
            Self::Rogue => "Rogue Cut",
        }
    }

    /// Whether one copy can't be both. Studios use some names for the same edit: an unrated
    /// or ultimate edition is often the extended one, and a special edition may change nothing.
    fn rules_out(self, other: Self) -> bool {
        use Cut::{Extended, Special, Theatrical, Ultimate, Unrated};
        match (self.min(other), self.max(other)) {
            (a, b) if a == b => false,
            (_, Special) | (Special, _) => false,
            (Theatrical, _) => true,
            (_, Unrated) | (Unrated, _) | (Extended, Ultimate) => false,
            _ => true,
        }
    }
}

/// What a release was made from, for the kinds that keep a film's running time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Medium {
    Web,
    BluRay,
}

/// One copy of a film or episode as its addon describes it. `Debug` hides the text, which can
/// carry an account's details.
#[derive(Clone, Eq, PartialEq)]
pub struct ReleaseMetadata {
    addon: String,
    torrent: Option<TorrentRef>,
    label: String,
    file: Option<String>,
    size: Option<u64>,
    cuts: BTreeSet<Cut>,
    medium: Option<Medium>,
    episode: Option<String>,
    resolution: Option<u16>,
}

impl fmt::Debug for ReleaseMetadata {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReleaseMetadata")
            .field("torrent", &self.torrent.is_some())
            .field("cuts", &self.cuts)
            .field("medium", &self.medium)
            .field("resolution", &self.resolution)
            .finish_non_exhaustive()
    }
}

/// How a member's copy lines up with the host's.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Compatibility {
    /// The same file, so the same timeline.
    Exact,
    Likely(Evidence),
    Unknown(Doubt),
    DifferentEpisode,
    /// The names say these are different edits.
    Conflict {
        host: Cut,
        yours: Cut,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Evidence {
    /// The same torrent, where one side does not say which file.
    Torrent,
    FileName,
    /// The same addon prints the same name.
    Label,
    Cut(Cut),
    /// Neither names a cut and both come from the same kind of master.
    Medium(Medium),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Doubt {
    Unnamed,
    OnlyHostNames(Cut),
    OnlyYoursNames(Cut),
    /// The names leave open which of several cuts this is.
    Ambiguous,
    /// The same torrent, but a different file in it.
    OtherFile,
}

impl Compatibility {
    pub fn blocked(self) -> bool {
        matches!(self, Self::Conflict { .. } | Self::DifferentEpisode)
    }

    /// Whether the host's roster should call this the host's release.
    pub fn is_same_release(self) -> bool {
        matches!(self, Self::Exact | Self::Likely(Evidence::Label))
    }
}

impl From<&PartyRelease> for ReleaseMetadata {
    fn from(release: &PartyRelease) -> Self {
        Self::read(
            release.addon.clone(),
            release.torrent.clone(),
            release.label.clone(),
            release.file_name.as_deref(),
            release.file_size,
        )
    }
}

impl ReleaseMetadata {
    pub fn of(group: &StreamGroup, source: &StreamSource) -> Self {
        let release = PartyRelease::of(group, source);
        let hints = &source.stream.behavior_hints;
        Self::read(
            release.addon,
            release.torrent,
            release.label,
            hints.filename.as_deref(),
            hints.video_size,
        )
    }

    fn read(
        addon: String,
        torrent: Option<TorrentRef>,
        label: String,
        filename: Option<&str>,
        size: Option<u64>,
    ) -> Self {
        let file = filename
            .and_then(file_name)
            .or_else(|| label.lines().find_map(file_name));
        // The file's own name outranks the text around it, which may describe a whole pack.
        let lines: Vec<Vec<String>> = file
            .iter()
            .map(String::as_str)
            .chain(label.lines())
            .map(words)
            .collect();
        let cuts = file
            .as_ref()
            .map(|_| cuts(&lines[0]))
            .filter(|cuts| !cuts.is_empty())
            .unwrap_or_else(|| lines.iter().flat_map(|line| cuts(line)).collect());
        Self {
            cuts,
            medium: medium(&lines),
            episode: lines.iter().find_map(|line| episode(line)),
            resolution: resolution(&lines),
            addon,
            torrent,
            label,
            file,
            size,
        }
    }

    /// Lines of picture, such as 1080.
    pub fn resolution(&self) -> Option<u16> {
        self.resolution
    }

    /// Whether the torrent, or a file name with its size, proves which file this is, whatever
    /// its label says.
    pub fn names_a_file(&self) -> bool {
        self.torrent.is_some() || self.named_size().is_some()
    }

    /// Whether this is the copy `other` describes. Labels carry a cache mark and an age that
    /// change between lookups, so the same file under a new label still counts.
    pub fn is_copy(&self, other: &Self) -> bool {
        self == other || self.against(other) == Compatibility::Exact
    }

    /// Whether both names say which episode they are, and it is the same.
    pub fn same_episode(&self, other: &Self) -> bool {
        self.episode.is_some() && self.episode == other.episode
    }

    fn named_size(&self) -> Option<(&str, u64)> {
        Some((self.file.as_deref()?, self.size.filter(|size| *size > 0)?))
    }

    /// How this copy lines up with `host`, for copies of the same film or episode.
    pub fn against(&self, host: &Self) -> Compatibility {
        use Compatibility::{Conflict, Exact, Likely, Unknown};
        if let (Some(ours), Some(theirs)) = (&self.episode, &host.episode)
            && ours != theirs
        {
            return Compatibility::DifferentEpisode;
        }
        let mut same_torrent = false;
        if let (Some(ours), Some(theirs)) = (&self.torrent, &host.torrent)
            && ours.info_hash == theirs.info_hash
        {
            // With no index on either side, both engines pick the same largest video.
            if ours.file_idx == theirs.file_idx {
                return Exact;
            }
            if ours.file_idx.is_some() && theirs.file_idx.is_some() {
                return match conflict(&host.cuts, &self.cuts) {
                    Some((host, yours)) => Conflict { host, yours },
                    None => Unknown(Doubt::OtherFile),
                };
            }
            same_torrent = true;
        }
        if self.named_size().is_some() && self.named_size() == host.named_size() {
            return Exact;
        }
        if let Some((host, yours)) = conflict(&host.cuts, &self.cuts) {
            return Conflict { host, yours };
        }
        if same_torrent {
            return Likely(Evidence::Torrent);
        }
        if self.file.is_some() && self.file == host.file {
            return Likely(Evidence::FileName);
        }
        if !self.label.trim().is_empty() && self.addon == host.addon && self.label == host.label {
            return Likely(Evidence::Label);
        }
        let several = |cuts: &BTreeSet<Cut>| cuts.len() > 1 && cuts.contains(&Cut::Theatrical);
        match (host.cuts.first(), self.cuts.first()) {
            _ if several(&host.cuts) || several(&self.cuts) => Unknown(Doubt::Ambiguous),
            (Some(cut), Some(_)) if host.cuts == self.cuts => Likely(Evidence::Cut(*cut)),
            (Some(_), Some(_)) => Unknown(Doubt::Ambiguous),
            (Some(cut), None) => Unknown(Doubt::OnlyHostNames(*cut)),
            (None, Some(cut)) => Unknown(Doubt::OnlyYoursNames(*cut)),
            (None, None) => match (host.medium, self.medium) {
                (Some(theirs), Some(ours)) if theirs == ours => Likely(Evidence::Medium(ours)),
                _ => Unknown(Doubt::Unnamed),
            },
        }
    }
}

fn conflict(host: &BTreeSet<Cut>, yours: &BTreeSet<Cut>) -> Option<(Cut, Cut)> {
    let apart = host
        .iter()
        .all(|host| yours.iter().all(|yours| host.rules_out(*yours)));
    apart.then(|| Some((*host.first()?, *yours.first()?)))?
}

/// Lowercase words, with apostrophes dropped so "Director's" reads as one.
fn words(text: &str) -> Vec<String> {
    text.chars()
        .filter(|c| !is_hidden_char(*c) && !matches!(c, '\'' | '\u{2019}' | '`'))
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `text`'s video file name, its separators made alike; `None` when it names no video file.
fn file_name(text: &str) -> Option<String> {
    const VIDEO: [&str; 8] = ["mkv", "mp4", "avi", "m4v", "ts", "m2ts", "mov", "webm"];
    let name = text.rsplit(['/', '\\']).next()?;
    let words = words(name);
    (words.len() > 1 && VIDEO.contains(&words.last()?.as_str()) && name.contains('.'))
        .then(|| words.join("."))
}

fn is_year(word: &str) -> bool {
    word.len() == 4
        && word
            .parse::<u16>()
            .is_ok_and(|year| (1900..=2099).contains(&year))
}

/// The cuts one line names. A word that could belong to a title, as in "Uncut Gems", counts
/// only after the year when the line has one.
fn cuts(line: &[String]) -> BTreeSet<Cut> {
    let title_ends = line.iter().rposition(|word| is_year(word));
    let word = |at: usize| line.get(at).map_or("", String::as_str);
    let edition = |at: usize| matches!(word(at), "cut" | "edition" | "version");
    let mut found = BTreeSet::new();
    for at in 0..line.len() {
        let previous = at.checked_sub(1).map_or("", word);
        if matches!(previous, "non" | "not" | "no") {
            continue;
        }
        let past_title = title_ends.is_none_or(|end| at > end);
        let next = word(at + 1);
        let cut = match word(at) {
            "theatrical" if matches!(next, "trailer" | "audio" | "mix" | "track") => None,
            "theatrical" if past_title || edition(at + 1) => Some(Cut::Theatrical),
            "extended" if matches!(next, "trailer" | "scenes" | "mix" | "universe") => None,
            "extended" if past_title || edition(at + 1) => Some(Cut::Extended),
            "directors" if edition(at + 1) => Some(Cut::Directors),
            "director" if next == "s" && edition(at + 2) => Some(Cut::Directors),
            // Bare initials: only where a release name puts its edition.
            "dc" if is_year(previous) => Some(Cut::Directors),
            "final" if past_title && next == "cut" => Some(Cut::Final),
            "ultimate" if edition(at + 1) => Some(Cut::Ultimate),
            "unrated" | "uncut" if past_title => Some(Cut::Unrated),
            "special" if next == "edition" => Some(Cut::Special),
            "redux" if past_title => Some(Cut::Redux),
            "assembly" if next == "cut" => Some(Cut::Assembly),
            "rogue" if next == "cut" => Some(Cut::Rogue),
            _ => None,
        };
        found.extend(cut);
    }
    found
}

/// The one kind of master the lines name, if they agree.
fn medium(lines: &[Vec<String>]) -> Option<Medium> {
    let mut found = None;
    for line in lines {
        for (at, word) in line.iter().enumerate() {
            let next = line.get(at + 1).map_or("", String::as_str);
            let medium = match word.as_str() {
                "webdl" | "webrip" => Medium::Web,
                "web" if matches!(next, "dl" | "rip" | "h264" | "h265" | "x264" | "x265") => {
                    Medium::Web
                }
                "bluray" | "bdrip" | "brrip" | "bdremux" | "remux" => Medium::BluRay,
                "blu" if next == "ray" => Medium::BluRay,
                _ => continue,
            };
            if found.is_some_and(|found| found != medium) {
                return None;
            }
            found = Some(medium);
        }
    }
    found
}

/// The episodes a line names, as "1.2" for S01E02 and "1.1.2" for S01E01-E02.
fn episode(line: &[String]) -> Option<String> {
    let number = |text: &str| text.parse::<u16>().ok();
    line.iter().enumerate().find_map(|(at, word)| {
        let (season, rest) = word.strip_prefix('s')?.split_once('e')?;
        let mut numbers = vec![number(season)?];
        for episode in rest.split('e') {
            numbers.push(number(episode)?);
        }
        numbers.extend(
            line[at + 1..]
                .iter()
                .map_while(|word| number(word.strip_prefix('e')?)),
        );
        let numbers: Vec<String> = numbers.iter().map(u16::to_string).collect();
        Some(numbers.join("."))
    })
}

fn resolution(lines: &[Vec<String>]) -> Option<u16> {
    const NAMED: [(&str, u16); 6] = [
        ("2160p", 2160),
        ("1440p", 1440),
        ("1080p", 1080),
        ("720p", 720),
        ("576p", 576),
        ("480p", 480),
    ];
    let mut words = lines.iter().flatten().map(String::as_str);
    words
        .clone()
        .find_map(|word| NAMED.iter().find(|(name, _)| *name == word))
        .map(|(_, lines)| *lines)
        // A 1080p encode of a UHD disc says both, so these words only count alone.
        .or_else(|| {
            words
                .any(|word| matches!(word, "4k" | "uhd"))
                .then_some(2160)
        })
}
