//! What the Sources sheet says about each source. Addons print their facts in any order and any
//! number of lines; every row here puts them in the same three.
use super::Listed;
use crate::{
    playback::{
        label_text::{is_pictograph, plain},
        selection::{SourceRef, ranked, ready, recommended, show_chosen_copy},
        source_prefs::{Order, SourcePrefs, manifest_id, size_gb},
        torrent_ui,
        traits::Traits,
    },
    ui::status::Tone,
};
use panorama_core::addons::{StreamGroup, StreamSource, StreamState};
use std::collections::HashSet;

/// How much of a description is read.
const SCAN: usize = 2000;
/// Longest text one line lays out; the sheet shows far less.
const LINE: usize = 200;
/// Longest provider name beside the addon's.
const PROVIDER: usize = 40;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Row {
    pub source: SourceRef,
    pub quality: &'static str,
    /// "Dolby Vision", "HDR10+" or "HDR".
    pub range: Option<&'static str>,
    /// "14.2 GB".
    pub size: Option<String>,
    /// The addon and whom it got the source from, the seeders, then the release.
    pub detail: String,
    /// Whatever else the addon says: sound, languages, indexer.
    pub extra: Option<String>,
    pub state: Option<(Tone, &'static str)>,
}

impl Row {
    /// The row as a screen reader says it.
    pub fn spoken(&self) -> String {
        [
            Some(self.quality),
            self.range,
            self.size.as_deref(),
            self.state.map(|(_, word)| word),
            Some(&self.detail),
            self.extra.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ")
    }
}

/// The rows to show, best first, and how many the user's filters leave out.
pub(super) fn rows(listed: &Listed, show_hidden: bool) -> (Vec<Row>, usize) {
    let mut shown = recommended(&listed.groups, &listed.taste);
    if listed.taste.sources.dedupe
        && let Some(chosen) = listed.selected
        && ranked(&listed.groups).contains(&chosen)
    {
        show_chosen_copy(&listed.groups, &mut shown, chosen);
    }
    let hidden = ranked(&listed.groups).len() - shown.len();
    if show_hidden && hidden > 0 {
        let mut all = listed.taste.clone();
        all.sources = SourcePrefs {
            order: all.sources.order,
            addons: all.sources.addons,
            language: all.sources.language,
            ..Default::default()
        };
        // Hidden sources follow the ones Play may pick.
        let rest: Vec<_> = recommended(&listed.groups, &all)
            .into_iter()
            .filter(|at| !shown.contains(at))
            .collect();
        shown.extend(rest);
    }
    let rows = shown
        .into_iter()
        .filter_map(|at| {
            let group = listed.groups.get(at.group)?;
            let StreamState::Ready(streams) = &group.state else {
                return None;
            };
            Some(row(at, &group.name, streams.get(at.stream)?))
        })
        .collect();
    (rows, hidden)
}

fn row(at: SourceRef, addon: &str, source: &StreamSource) -> Row {
    let video = Traits::of(source);
    let torrent = torrent_ui::is_torrent(source);
    let addon = plain(addon, 80);
    let release = release(source);
    let provider = provider(source.name.as_deref().unwrap_or_default(), &addon, &release);
    let seeders = torrent
        .then(|| torrent_ui::seeders(source))
        .flatten()
        .map(torrent_ui::seeders_label);
    let extra = extra(source, &[&addon, &provider], &release);
    let detail = [Some(addon), Some(provider), seeders, Some(release)]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    Row {
        source: at,
        quality: video.quality().unwrap_or("Unknown quality"),
        range: video.range.and_then(|range| range.badge()),
        size: size_gb(source).map(|gb| {
            if gb < 1.0 {
                format!("{:.0} MB", gb * 1024.0)
            } else {
                format!("{gb:.1} GB")
            }
        }),
        detail,
        extra: (!extra.is_empty()).then_some(extra),
        state: match (torrent, ready(source)) {
            (true, _) => Some((Tone::Neutral, "Torrent")),
            (false, Some(true)) => Some((Tone::Positive, "Ready")),
            (false, Some(false)) => Some((Tone::Caution, "Not ready")),
            (false, None) => None,
        },
    }
}

/// `text`'s words, lowercased and without punctuation, to compare what two labels say.
fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
}

/// Words that only say what the size, the quality, its badge or the state already do.
fn says_nothing(word: &str) -> bool {
    const SAID: [&str; 24] = [
        "ready",
        "not",
        "cached",
        "uncached",
        "instant",
        "download",
        "torrent",
        "p2p",
        "web",
        "link",
        "low",
        "quality",
        "dolby",
        "vision",
        "n",
        "a",
        "unknown",
        "none",
        "null",
        "undefined",
        "source",
        "stream",
        "streams",
        "library",
    ];
    let video = Traits::parse(word);
    SAID.contains(&word) || video.height.is_some() || video.range.is_some()
}

/// A number, or one with a unit: "3d", "1h", "44.8", "Mbps".
fn is_measure(word: &str) -> bool {
    const UNITS: [&str; 14] = [
        "tb", "tib", "gb", "gib", "mb", "mib", "kb", "tbps", "gbps", "mbps", "kbps", "min", "fps",
        "b",
    ];
    let unit = word.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ','));
    let unit = unit.to_lowercase();
    (unit.len() < word.len() && matches!(&*unit, "" | "d" | "h" | "m" | "s" | "y" | "w" | "mo"))
        || UNITS.contains(&&*unit)
        || unit
            .strip_suffix("/s")
            .is_some_and(|unit| UNITS.contains(&unit))
}

/// `text` without the sizes it prints ("14.2 GB"), which the first line has.
fn without_sizes(text: &str) -> String {
    let sizes = ["tb", "tib", "gb", "gib", "mb", "mib"];
    let words: Vec<&str> = text.split_whitespace().collect();
    let number = |word: &str| word.parse::<f32>().is_ok();
    let unit = |word: &str| sizes.contains(&&*word.to_lowercase());
    let joined = |word: &str| {
        let at = word.find(|c: char| c.is_ascii_alphabetic());
        at.is_some_and(|at| number(&word[..at]) && unit(&word[at..]))
    };
    words
        .iter()
        .enumerate()
        .filter(|(at, word)| {
            let before = at.checked_sub(1).is_some_and(|at| number(words[at]));
            let after = words.get(at + 1).is_some_and(|next| unit(next));
            !(joined(word) || number(word) && after || unit(word) && before)
        })
        .map(|(_, word)| *word)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Everything the addon says below the source's name. The protocol calls a title and a
/// description the same field.
fn description(source: &StreamSource) -> &str {
    (source.description.as_deref())
        .or(source.title.as_deref())
        .unwrap_or_default()
}

/// What the file is called: its own name, else the line of the labels that names it.
fn release(source: &StreamSource) -> String {
    if let Some(file) = &source.stream.behavior_hints.filename {
        let file = plain(file, LINE);
        if !file.is_empty() {
            return file;
        }
    }
    let text = description(source);
    let named = text.lines().find_map(|line| {
        let (label, value) = line.split_once(':')?;
        let label = plain(label, 40).to_lowercase();
        matches!(&*label, "name" | "file" | "filename" | "title" | "release").then_some(value)
    });
    named
        .into_iter()
        .chain(text.lines())
        .chain(source.name.as_deref())
        .map(|line| {
            let line = torrent_ui::split_seeders(line).0;
            without_sizes(&plain(&line, LINE))
        })
        .find(|line| !line.is_empty())
        .unwrap_or_default()
}

/// Whom the addon got the source from, out of the name it gives the source: a debrid service, or
/// the addon behind an addon. Empty when the name says only what the row already does.
fn provider(name: &str, addon: &str, release: &str) -> String {
    let known: HashSet<String> = words(addon).chain(words(release)).collect();
    let name = plain(name, LINE);
    let mut kept: Vec<&str> = vec![];
    let mut length = 0;
    let parts = name.split(|c: char| c.is_whitespace() || "[](){}〈〉【】|·•,".contains(c));
    for word in parts.map(|word| word.trim_matches(|c: char| !c.is_alphanumeric())) {
        let said = |word: String| known.contains(&word) || says_nothing(&word);
        let new = words(word).next().is_some()
            && !words(word).all(said)
            && !(is_measure(word) && word.starts_with(|c: char| c.is_ascii_digit()));
        if !new || kept.contains(&word) {
            continue;
        }
        length += word.chars().count() + 1;
        if length > PROVIDER {
            break;
        }
        kept.push(word);
    }
    kept.join(" ")
}

/// Whether a segment is about sound. Those stay even when the file's name holds them, since the
/// name is long and its end is cut.
fn is_audio(text: &str) -> bool {
    const SOUND: [&str; 14] = [
        "atmos", "truehd", "dts", "dd", "ddp", "eac3", "ac3", "aac", "flac", "opus", "pcm", "lpcm",
        "mp3", "dolby",
    ];
    words(text).any(|word| SOUND.contains(&&*word)) || text.split(' ').any(is_channels)
}

/// "5.1".
fn is_channels(word: &str) -> bool {
    matches!(word, "1.0" | "2.0" | "2.1" | "5.1" | "6.1" | "7.1")
}

/// The facts in the addon's description that `shown` and `release` leave out, one after another.
fn extra(source: &StreamSource, shown: &[&str], release: &str) -> String {
    let text: String = description(source).chars().take(SCAN).collect();
    let (text, _) = torrent_ui::split_seeders(&text);
    let shown: HashSet<String> = shown.iter().flat_map(|text| words(text)).collect();
    let named: HashSet<String> = words(release).collect();
    let mut seen = HashSet::new();
    let mut facts: Vec<String> = vec![];
    let mut length = 0;
    for segment in segments(&text) {
        let Some(fact) = fact(&segment) else {
            continue;
        };
        let all_in = |set: &HashSet<String>| words(&fact).all(|word| set.contains(&word));
        let said =
            all_in(&shown) || all_in(&named) && !(is_audio(&fact) && fact.split(' ').count() <= 4);
        let key = words(&fact).collect::<Vec<_>>().join(" ");
        if said || !seen.insert(key) {
            continue;
        }
        length += fact.chars().count() + 3;
        if length > LINE {
            break;
        }
        facts.push(fact);
    }
    facts.join(" · ")
}

/// Splits a description where addons do: at line ends, bars, bullets and pictographs. What
/// follows a pictograph for subtitles, dates, lengths or folders is left out: the row has no use
/// for it, and without its sign it would read as something else.
fn segments(text: &str) -> Vec<String> {
    let skips = |c: char| {
        matches!(
            c,
            '📝' | '💬' | '📅' | '📆' | '⏱' | '⌛' | '🕒' | '📁' | '📂'
        )
    };
    let mut segments = vec![];
    for line in text.lines() {
        let mut skipping = false;
        let mut segment = String::new();
        for c in line.chars() {
            // "7.1 🇬🇧" is sound and a language; as letters it would read "7.1 GB".
            let flag = matches!(u32::from(c), 0x1F1E6..=0x1F1FF);
            if flag && !skipping && segment.contains(char::is_alphanumeric) {
                segments.push(std::mem::take(&mut segment));
            }
            let ends = is_pictograph(c) && !matches!(u32::from(c), 0xFE00..=0xFE0F);
            if ends || matches!(c, '|' | '·' | '•' | '〈' | '〉' | '★') {
                if !skipping {
                    segments.push(std::mem::take(&mut segment));
                }
                segment.clear();
                if ends {
                    skipping = skips(c);
                }
            } else {
                segment.push(c);
            }
        }
        if !skipping {
            segments.push(segment);
        }
    }
    segments
}

/// One segment as a fact worth showing, or nothing when it only repeats the first line.
fn fact(segment: &str) -> Option<String> {
    let text = without_sizes(&plain(segment, LINE));
    let text = match text.split_once(':') {
        Some((label, value)) => match &*label.trim().to_lowercase() {
            "subtitles" | "subs" | "duration" | "name" | "title" | "file" | "filename" | "size"
            | "seeders" | "age" | "date" | "bitrate" => return None,
            "quality" | "languages" | "language" | "audio" | "message" | "source" | "indexer"
            | "codec" | "video" | "release" | "group" | "tracker" | "provider" => value.to_owned(),
            _ => text,
        },
        None => text,
    };
    // "Ready (TB)" leaves the service; a sentence keeps every word.
    let short = text.split_whitespace().count() <= 4;
    let kept: Vec<&str> = text
        .split_whitespace()
        .filter(|word| {
            let mut parts = words(word).peekable();
            !(short && parts.peek().is_some() && parts.all(|part| says_nothing(&part)))
        })
        .collect();
    let edge = |c: char| !c.is_alphanumeric() && c != '+';
    let mut text = kept.join(" ").trim_matches(edge).to_owned();
    // A bracket whose partner was trimmed away.
    for (open, close) in [('(', ')'), ('[', ']')] {
        if text.contains(open) && !text.contains(close) {
            text.push(close);
        }
    }
    let measures = text
        .split(|c: char| c.is_whitespace() || c == '/')
        .filter(|word| !word.is_empty())
        .all(|word| is_measure(word) && !is_channels(word));
    // "TB" alone is TorBox, not a size.
    let measures = measures && text.contains(|c: char| c.is_ascii_digit());
    (!measures && words(&text).next().is_some()).then_some(text)
}

/// How many sources, and the order they are in.
pub(super) fn summary(count: usize, listed: &Listed) -> String {
    let sources = match count {
        1 => "1 source".to_owned(),
        count => format!("{count} sources"),
    };
    let prefs = &listed.taste.sources;
    let in_order = |order: Order| match order {
        Order::Recommended => format!("{sources}, recommended first"),
        Order::FullHd => format!("{sources}, 1080p first"),
        Order::UltraHd => format!("{sources}, 4K first"),
        Order::Smallest => format!("{sources}, smallest first"),
        Order::Addon => format!("{sources}, in your addons’ order"),
    };
    let addons = addons(&listed.groups);
    if let [only] = &addons[..] {
        return match only.order(listed) {
            Order::Addon => format!("{sources}, in {} order", possessive(&only.name)),
            order => in_order(order),
        };
    }
    let own: Vec<_> = (addons.iter())
        .filter(|addon| addon.order(listed) != prefs.order)
        .collect();
    let base = in_order(prefs.order);
    match &own[..] {
        [] => base,
        [one] => match one.order(listed) {
            Order::Addon => format!("{base} · {} in its own order", one.name),
            order => format!("{base} · {}: {}", one.name, order.label()),
        },
        several => format!("{base} · {} addons in their own order", several.len()),
    }
}

fn possessive(name: &str) -> String {
    if name.ends_with(['s', 'S']) {
        format!("{name}’")
    } else {
        format!("{name}’s")
    }
}

/// An addon with sources in the sheet, whose order can be chosen. Two copies of one addon share
/// an order, so they are one here.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Addon {
    /// Its manifest id, which its order is saved under.
    pub id: String,
    /// Its first group.
    pub group: usize,
    pub name: String,
}

impl Addon {
    pub fn order(&self, listed: &Listed) -> Order {
        let prefs = &listed.taste.sources;
        (listed.groups.get(self.group)).map_or(prefs.order, |group| prefs.order_of(group))
    }
}

pub(super) fn addons(groups: &[StreamGroup]) -> Vec<Addon> {
    let mut playable: Vec<usize> = ranked(groups).iter().map(|at| at.group).collect();
    playable.sort_unstable();
    playable.dedup();
    let mut addons: Vec<Addon> = vec![];
    for index in playable {
        let group = &groups[index];
        // The link the last play used is one source, with nothing to put in order.
        if group.name == crate::playback::selection::SAVED_GROUP {
            continue;
        }
        let name = plain(&group.name, 80);
        let same = |addon: &&mut Addon| manifest_id(&groups[addon.group]) == manifest_id(group);
        match addons.iter_mut().find(same) {
            Some(addon) if addon.name == name => {}
            Some(addon) => addon.name = format!("{}, {name}", addon.name),
            None => addons.push(Addon {
                id: manifest_id(group).to_owned(),
                group: index,
                name,
            }),
        }
    }
    addons
}

#[cfg(test)]
#[path = "rows_tests.rs"]
mod tests;
