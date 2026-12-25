//! What ranking reads off each source. Reading a label costs far more than comparing two
//! sources, so a source is read once, however often its lookup is ranked.
use super::{
    selection::{dead, ready},
    source::{ResolvedSource, resolve},
    source_prefs::size_gb,
    torrent_ui::seeders,
    traits::{Language, Traits},
};
use panorama_core::addons::{StreamGroup, StreamSource, StreamState};
use std::{cell::OnceCell, rc::Rc, sync::Arc};

/// What one playable source says about itself.
#[derive(Debug)]
pub(super) struct Facts {
    /// A direct link rather than a torrent.
    pub direct: bool,
    pub video: Traits,
    pub ready: Option<bool>,
    pub size_gb: Option<f32>,
    /// Not read for a direct link, whose seeders say nothing about it.
    pub seeders: Option<u32>,
    /// A torrent nobody seeds.
    pub dead: bool,
    /// Read only when the user asks for a language, which few do.
    languages: OnceCell<Vec<Language>>,
}

impl Facts {
    /// `None` for a source Panorama can't play.
    pub fn read(source: &StreamSource) -> Option<Self> {
        let direct = matches!(resolve(source).ok()?, ResolvedSource::Http(_));
        let seeders = (!direct).then(|| seeders(source)).flatten();
        Some(Self {
            direct,
            video: Traits::of(source),
            ready: ready(source),
            size_gb: size_gb(source),
            seeders,
            dead: seeders.is_some() && dead(source),
            languages: OnceCell::new(),
        })
    }

    /// Whether `source`, which these are the facts of, says it has sound in `language`.
    pub fn spoken_in(&self, language: Language, source: &StreamSource) -> bool {
        let languages = self.languages.get_or_init(|| Language::all_in(source));
        languages.contains(&language)
    }
}

/// The facts of a group's sources, by their place in it. `None` is one that can't play.
pub(super) type GroupFacts = Rc<[Option<Facts>]>;

pub(super) fn read_group(group: &StreamGroup) -> GroupFacts {
    match &group.state {
        StreamState::Ready(streams) => streams.iter().map(Facts::read).collect(),
        _ => Rc::default(),
    }
}

pub(super) fn read(groups: &[StreamGroup]) -> Vec<GroupFacts> {
    groups.iter().map(read_group).collect()
}

/// A lookup with its sources read. Addons answer one at a time, each answer listing the earlier
/// ones again, so [`Reading::follow`] reads only the groups it has not seen.
#[derive(Default)]
pub struct Reading {
    pub(super) groups: Arc<Vec<StreamGroup>>,
    pub(super) facts: Vec<GroupFacts>,
}

impl Reading {
    pub fn of(groups: &Arc<Vec<StreamGroup>>) -> Self {
        let mut reading = Self::default();
        reading.follow(groups);
        reading
    }

    /// Takes the lookup's newer answer, or another lookup.
    pub fn follow(&mut self, groups: &Arc<Vec<StreamGroup>>) {
        let known = |group| self.groups.iter().position(|known| known == group);
        self.facts = (groups.iter())
            .map(|group| match known(group) {
                Some(at) => self.facts[at].clone(),
                None => read_group(group),
            })
            .collect();
        self.groups = groups.clone();
    }

    /// How many sources Panorama can play, whatever the preferences hide.
    pub fn playable(&self) -> usize {
        self.facts
            .iter()
            .flat_map(|group| group.iter())
            .flatten()
            .count()
    }
}
