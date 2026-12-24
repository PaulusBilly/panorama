//! Repairs already made, so the same subtitle on the same film needs no second comparison.
use super::TimingMap;
use std::collections::VecDeque;

/// A SHA-256, of a subtitle's bytes or of what tells one film file from every other.
pub type Fingerprint = [u8; 32];

/// Raise this with any change to what the comparison finds: a repair an older one made is then
/// made again.
pub const ALGO_VERSION: u32 = 1;

/// Most repairs kept.
const MOST: usize = 64;

/// What a repair is good for: these exact bytes on this exact file, by this comparison.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RepairKey {
    pub film: Fingerprint,
    pub subtitle: Fingerprint,
    pub version: u32,
}

impl RepairKey {
    pub fn new(film: Fingerprint, subtitle: Fingerprint) -> Self {
        Self {
            film,
            subtitle,
            version: ALGO_VERSION,
        }
    }
}

struct Made {
    key: RepairKey,
    map: TimingMap,
    declined: bool,
}

/// The latest repairs, the one used longest ago first.
#[derive(Default)]
pub struct Repairs {
    made: VecDeque<Made>,
}

impl Repairs {
    /// Keeps a repair that shows, also one the viewer had declined before asking again.
    pub fn confirm(&mut self, key: RepairKey, map: TimingMap) {
        self.made.retain(|made| made.key != key);
        if self.made.len() == MOST {
            self.made.pop_front();
        }
        self.made.push_back(Made {
            key,
            map,
            declined: false,
        });
    }

    /// The viewer put the subtitle back or timed it by hand: it is only repaired when asked.
    pub fn decline(&mut self, key: RepairKey) {
        if let Some(made) = self.made.iter_mut().find(|made| made.key == key) {
            made.declined = true;
        }
    }

    /// The repair made before, for a viewer who asks.
    pub fn asked(&mut self, key: RepairKey) -> Option<TimingMap> {
        self.find(key).map(|made| made.map.clone())
    }

    /// The repair to make unasked: none that was declined.
    pub fn unasked(&mut self, key: RepairKey) -> Option<TimingMap> {
        self.find(key)
            .filter(|made| !made.declined)
            .map(|made| made.map.clone())
    }

    fn find(&mut self, key: RepairKey) -> Option<&Made> {
        let at = self.made.iter().position(|made| made.key == key)?;
        let made = self.made.remove(at)?;
        self.made.push_back(made);
        self.made.back()
    }
}
