//! The rows each player panel shows, derived from playback state.
use super::subtitles;
use crate::{
    film_display::{Quality, addon_message},
    playback::{
        model::{PlaybackModel, Status},
        selection::SourceRef,
        source, torrent_ui,
    },
};
use panorama_core::{
    addons::{StreamGroup, StreamSource, StreamState},
    party::{Compatibility, Evidence, ReleaseMetadata},
};

/// Every panel shares one width, so switching panels never resizes the surface.
pub(super) const PANEL_WIDTH: f32 = 320.0;
/// Sources is wider: a release name plus up to three quality badges fits on one line.
const SOURCES_WIDTH: f32 = 360.0;

/// No source: every row of the Sources page is unselected.
pub(super) const NOTHING_PLAYS: SourceRef = SourceRef {
    group: usize::MAX,
    stream: 0,
};

/// What activating a row does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RowKey {
    /// Select an audio track.
    Audio(i64),
    /// Switch to a source.
    Source(SourceRef),
    /// Choose a subtitle language, or Off.
    Language(subtitles::Choice),
    /// Select a subtitle track.
    Subtitle(i64),
}

/// One radio option.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub key: RowKey,
    pub label: String,
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub selected: bool,
    pub disabled: bool,
    pub multiline: bool,
    /// Party guest: how this copy lines up with the host's.
    pub reason: Option<String>,
    /// Party guest: asking whether to play this copy although it may not line up.
    pub confirm: bool,
}

/// A line of caption copy inside a section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    pub danger: bool,
}

/// An addon's group of rows under a sticky label.
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub label: Option<String>,
    pub rows: Vec<Row>,
    pub note: Option<Note>,
}

/// One child of a panel's scrolling list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Item {
    /// A section label, by section.
    Label(usize),
    /// An option row, by flat index.
    Row(usize),
    /// A section note, by section.
    Note(usize),
    /// The empty-panel line.
    Empty,
    /// The danger line.
    Error,
}

/// A whole panel page.
#[derive(Clone, Debug, PartialEq)]
pub struct Content {
    pub title: &'static str,
    /// Preferred width in logical pixels, before the window clamp.
    pub width: f32,
    pub sections: Vec<Section>,
    /// Shown when there is nothing to list.
    pub empty: Option<&'static str>,
    /// A danger line under the rows.
    pub error: Option<String>,
}

impl Content {
    /// Every row in display order.
    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.sections.iter().flat_map(|section| section.rows.iter())
    }

    /// Which rows can take focus or selection, in display order.
    pub fn enabled(&self) -> Vec<bool> {
        self.rows().map(|row| !row.disabled).collect()
    }

    /// Index of the selected row.
    pub fn selected(&self) -> Option<usize> {
        self.rows().position(|row| row.selected)
    }

    /// The row at a flat index.
    pub fn row(&self, index: usize) -> Option<&Row> {
        self.rows().nth(index)
    }

    /// The scroll children in display order; the renderer and keyboard scrolling share it.
    pub fn items(&self) -> Vec<Item> {
        let mut items = vec![];
        let mut flat = 0;
        for (index, section) in self.sections.iter().enumerate() {
            if section.label.is_some() {
                items.push(Item::Label(index));
            }
            for _ in &section.rows {
                items.push(Item::Row(flat));
                flat += 1;
            }
            if section.note.is_some() {
                items.push(Item::Note(index));
            }
        }
        if self.empty.is_some() {
            items.push(Item::Empty);
        }
        if self.error.is_some() {
            items.push(Item::Error);
        }
        items
    }
}

/// The Audio panel.
pub fn audio(model: &PlaybackModel) -> Content {
    let rows: Vec<Row> = model
        .audio
        .iter()
        .map(|track| Row {
            key: RowKey::Audio(track.id),
            label: track.label.clone(),
            description: track.description.clone(),
            tags: vec![],
            selected: track.selected,
            disabled: false,
            multiline: false,
            reason: None,
            confirm: false,
        })
        .collect();
    Content {
        title: "Audio",
        width: PANEL_WIDTH,
        empty: rows.is_empty().then_some("No audio tracks"),
        sections: vec![Section {
            label: None,
            rows,
            note: None,
        }],
        error: match model.status {
            Status::Error(error) => Some(error.message().into()),
            _ => None,
        },
    }
}

/// The Subtitles panel's two row sections; the Appearance column has no rows. `locked` while a
/// party member follows the host's subtitles: the rows show the host's pick but take no input.
pub fn subtitles(view: &subtitles::View, locked: bool) -> Content {
    let row = |key, label: String, description, selected| Row {
        key,
        label,
        description,
        tags: vec![],
        selected,
        disabled: locked,
        multiline: false,
        reason: None,
        confirm: false,
    };
    let languages = view
        .languages
        .iter()
        .map(|choice| {
            let label = match choice {
                subtitles::Choice::Off => "Off".into(),
                subtitles::Choice::Lang(lang) => lang.name().into_owned(),
            };
            row(
                RowKey::Language(*choice),
                label,
                None,
                *choice == view.active,
            )
        })
        .collect();
    let tracks: Vec<Row> = view
        .tracks
        .iter()
        .map(|track| {
            row(
                RowKey::Subtitle(track.id),
                track.label.clone(),
                track.description.clone(),
                view.selected == Some(track.id),
            )
        })
        .collect();
    let note = |text: &str| {
        Some(Note {
            text: text.into(),
            danger: false,
        })
    };
    let locked_note = locked
        .then(|| note("Following the host's subtitles."))
        .flatten();
    let track_note = match (view.active, tracks.is_empty()) {
        _ if locked => locked_note.clone(),
        (subtitles::Choice::Off, _) => note("Subtitles are off."),
        (_, true) if view.loading => note("Loading subtitles\u{2026}"),
        (_, true) => note("No subtitles"),
        _ => None,
    };
    Content {
        title: "Subtitles",
        width: PANEL_WIDTH,
        sections: vec![
            Section {
                label: Some("Language".into()),
                rows: languages,
                note: locked_note,
            },
            Section {
                label: Some("Track".into()),
                rows: tracks,
                note: track_note,
            },
        ],
        empty: None,
        error: None,
    }
}

fn zero_width(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}')
}

/// An addon's source name without the padding it adds to line up columns in Stremio: invisible
/// joiners beside spaces are dropped and runs of spaces become one. A joiner between two visible
/// characters is kept, so emoji sequences survive.
pub(super) fn tidy_label(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let visible = |c: Option<&char>| c.is_some_and(|c| !c.is_whitespace());
    let kept: String = chars
        .iter()
        .enumerate()
        .filter(|&(index, &c)| {
            !zero_width(c)
                || (visible(chars[..index].iter().rev().find(|c| !zero_width(**c)))
                    && visible(chars[index + 1..].iter().find(|c| !zero_width(**c))))
        })
        .map(|(_, &c)| c)
        .collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn source_row(group: usize, index: usize, stream: &StreamSource, current: SourceRef) -> Row {
    let key = SourceRef {
        group,
        stream: index,
    };
    let selected = key == current;
    let playable = source::resolve(stream).is_ok();
    let quality = Quality::from_source(stream);
    let torrent = torrent_ui::is_torrent(stream);
    let mut tags: Vec<String> = torrent.then(|| "Torrent".to_owned()).into_iter().collect();
    tags.extend(quality.video.map(str::to_owned));
    if quality.surround {
        tags.push("5.1".into());
    }
    let label = stream
        .name
        .as_deref()
        .or(stream.title.as_deref())
        .map(tidy_label)
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| "Source".into());
    Row {
        key: RowKey::Source(key),
        description: if playable {
            let text = stream.title.clone().or_else(|| stream.description.clone());
            // The count moves from the text to its own suffix, so it is not shown twice.
            let (text, mut count) = match text {
                Some(text) if torrent => {
                    let (text, count) = torrent_ui::split_seeders(&text);
                    (Some(text), count)
                }
                text => (text, None),
            };
            if torrent && count.is_none() {
                count = stream
                    .description
                    .as_deref()
                    .and_then(torrent_ui::parse_seeders);
            }
            let description =
                text.filter(|description| !description.is_empty() && *description != label);
            let seeders = count.map(torrent_ui::seeders_label);
            match (description, seeders) {
                (Some(description), Some(seeders)) => Some(format!("{description} · {seeders}")),
                (description, seeders) => description.or(seeders),
            }
        } else {
            Some(format!(
                "{} Panorama can’t play",
                source::unsupported_kind(stream)
            ))
        },
        label,
        tags,
        selected,
        disabled: !selected && !playable,
        multiline: true,
        reason: None,
        confirm: false,
    }
}

/// The Sources panel: one section per addon. Addons with sources lead in account order, then
/// those with none, then those that failed.
pub fn sources(groups: &[StreamGroup], current: SourceRef) -> Content {
    let mut sections: Vec<Section> = groups
        .iter()
        .enumerate()
        .filter_map(|(group, item)| match &item.state {
            StreamState::Ready(streams) if !silent(item, streams) => Some(Section {
                label: Some(item.name.clone()),
                rows: streams
                    .iter()
                    .enumerate()
                    .map(|(index, stream)| source_row(group, index, stream, current))
                    .collect(),
                note: None,
            }),
            _ => None,
        })
        .collect();
    sections.extend(without_sources(groups));
    sources_page(groups, sections)
}

fn sources_page(groups: &[StreamGroup], sections: Vec<Section>) -> Content {
    Content {
        title: "Sources",
        width: SOURCES_WIDTH,
        empty: groups.is_empty().then_some("No sources available."),
        sections,
        error: None,
    }
}

/// The error an addon reports in place of sources.
fn addon_error(group: &StreamGroup) -> Option<String> {
    addon_message(group).and_then(|(marked, text)| marked.then_some(text))
}

/// Whether an addon's answer has nothing to list: no rows, or only its error.
fn silent(group: &StreamGroup, streams: &[StreamSource]) -> bool {
    streams.is_empty() || addon_error(group).is_some()
}

/// A line for each addon with nothing to list: those with no sources, then those that failed or
/// say why they have none.
fn without_sources(groups: &[StreamGroup]) -> Vec<Section> {
    let notes = |failed: bool| {
        groups.iter().filter_map(move |item| {
            let error = addon_error(item);
            let text = match &item.state {
                StreamState::Ready(_) if error.is_some() => error.filter(|_| failed)?,
                StreamState::Failed(_) if failed => "Sources could not be loaded.".into(),
                StreamState::Ready(streams) if !failed && streams.is_empty() => {
                    "No sources from this addon.".into()
                }
                StreamState::Empty if !failed => "No sources from this addon.".into(),
                _ => return None,
            };
            Some(Section {
                label: Some(item.name.clone()),
                rows: vec![],
                note: Some(Note {
                    text,
                    danger: failed,
                }),
            })
        })
    };
    notes(false).chain(notes(true)).collect()
}

/// What a party guest's Sources page is judged against.
#[derive(Clone, Debug, PartialEq)]
pub struct Guest {
    pub host: ReleaseMetadata,
    /// The copy being asked about before it plays.
    pub confirm: Option<SourceRef>,
}

/// A party guest's Sources panel: the host's own file first, then copies by how surely they
/// share its timeline. Another cut is listed but can't be picked.
pub fn guest_sources(groups: &[StreamGroup], current: SourceRef, guest: &Guest) -> Content {
    let mut tiers: [Vec<Row>; 5] = Default::default();
    let mut likely_same_file = false;
    for (group, item) in groups.iter().enumerate() {
        let StreamState::Ready(streams) = &item.state else {
            continue;
        };
        if silent(item, streams) {
            continue;
        }
        for (index, stream) in streams.iter().enumerate() {
            let copy = ReleaseMetadata::of(item, stream);
            let found = copy.against(&guest.host);
            let mut row = source_row(group, index, stream, current);
            // Several addons share a section here, so each row names its own.
            row.description = Some(match row.description {
                Some(text) => format!("{} · {text}", item.name),
                None => item.name.clone(),
            });
            if let Some(lines) = copy.resolution() {
                row.tags.retain(|tag| !matches!(tag.as_str(), "4K" | "HD"));
                row.tags.insert(0, format!("{lines}p"));
            }
            row.reason = Some(crate::party::copies::reason(found));
            row.confirm = guest
                .confirm
                .is_some_and(|at| row.key == RowKey::Source(at));
            row.disabled |= !row.selected && found.blocked();
            likely_same_file |= matches!(
                found,
                Compatibility::Likely(Evidence::Torrent | Evidence::FileName | Evidence::Label)
            );
            let tier = match found {
                Compatibility::Exact => 0,
                Compatibility::Likely(_) => 1,
                Compatibility::Unknown(_) => 2,
                Compatibility::Conflict { .. } => 3,
                Compatibility::DifferentEpisode => 4,
            };
            tiers[tier].push(row);
        }
    }
    let labels = [
        "Host\u{2019}s copy",
        "Likely the same cut",
        "Cut not confirmed",
        "Different cut",
        "Different episode",
    ];
    let missing = match guest.host.resolution() {
        Some(lines) => {
            format!(
                "Couldn\u{2019}t confirm any of your copies as the host\u{2019}s {lines}p file."
            )
        }
        None => "Couldn\u{2019}t confirm any of your copies as the host\u{2019}s file.".into(),
    };
    let mut sections: Vec<Section> = labels
        .into_iter()
        .zip(tiers)
        .enumerate()
        .filter(|(tier, (_, rows))| {
            !groups.is_empty() && ((*tier == 0 && !likely_same_file) || !rows.is_empty())
        })
        .map(|(_, (label, rows))| Section {
            label: Some(label.into()),
            note: rows.is_empty().then(|| Note {
                text: missing.clone(),
                danger: false,
            }),
            rows,
        })
        .collect();
    sections.extend(without_sources(groups));
    sources_page(groups, sections)
}

#[cfg(test)]
#[path = "content_tests.rs"]
mod tests;
