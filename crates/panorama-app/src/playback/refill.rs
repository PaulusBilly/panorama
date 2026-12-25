//! How much film to hold before playing on after a stall. Alone, that is the viewer's own
//! setting. In a watch party everyone waits it out, so it is sized by how the source keeps up.
use panorama_core::party::refill_seconds;

/// How much of each new measurement counts, one coming about every second.
const NEWEST: f64 = 0.3;

#[derive(Clone, Copy, Debug, Default)]
pub struct Refill {
    in_party: bool,
    /// What the source has lately sent while the player asked for more.
    download_mbps: Option<f64>,
    film_mbps: Option<f64>,
    /// The wait the player was last given.
    given: Option<f64>,
}

impl Refill {
    pub fn set_in_party(&mut self, on: bool) {
        self.in_party = on;
    }

    /// Takes in how fast the source sent, `demanded` being whether the player asked for all it
    /// could: one that holds enough says nothing about the source.
    pub fn measured(&mut self, download: Option<f64>, film: Option<f64>, demanded: bool) {
        self.film_mbps = film;
        if let Some(rate) = download.filter(|rate| demanded && rate.is_finite() && *rate > 0.0) {
            let smooth = |held: f64| held + (rate - held) * NEWEST;
            self.download_mbps = Some(self.download_mbps.map_or(rate, smooth));
        }
    }

    /// Whole seconds, so a wavering rate doesn't change it all the time. `usual` is the
    /// viewer's own setting.
    pub fn wait(&self, usual: f64) -> f64 {
        if self.in_party {
            refill_seconds(usual, self.download_mbps, self.film_mbps).round()
        } else {
            usual
        }
    }

    /// The wait to give the player, unless it has that one.
    pub fn due(&mut self, usual: f64) -> Option<f64> {
        let wait = self.wait(usual);
        (self.given.replace(wait) != Some(wait)).then_some(wait)
    }

    /// The player was given another wait meanwhile, as after a seek.
    pub fn overruled(&mut self) {
        self.given = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fed(in_party: bool, download: f64) -> Refill {
        let mut refill = Refill::default();
        refill.set_in_party(in_party);
        for _ in 0..30 {
            refill.measured(Some(download), Some(10.0), true);
        }
        refill
    }

    #[test]
    fn only_a_party_changes_the_viewers_own_wait() {
        assert_eq!(fed(false, 5.0).wait(8.0), 8.0);
        assert_eq!(fed(true, 40.0).wait(8.0), 3.0);
        assert!(fed(true, 8.0).wait(8.0) > 8.0);
        let mut unmeasured = Refill::default();
        unmeasured.set_in_party(true);
        assert_eq!(unmeasured.wait(8.0), 8.0);
    }

    #[test]
    fn a_player_with_enough_loaded_does_not_make_its_source_look_slow() {
        let mut refill = fed(true, 40.0);
        for _ in 0..30 {
            refill.measured(Some(0.5), Some(10.0), false);
        }
        assert_eq!(refill.wait(8.0), 3.0);
    }

    #[test]
    fn the_player_is_told_only_of_another_wait() {
        let mut refill = fed(true, 40.0);
        assert_eq!(refill.due(8.0), Some(3.0));
        refill.measured(Some(39.0), Some(10.0), true);
        assert_eq!(refill.due(8.0), None);
        refill.overruled();
        assert_eq!(refill.due(8.0), Some(3.0));
    }
}
