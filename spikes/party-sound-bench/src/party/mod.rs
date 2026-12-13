//! The app's own matcher, from its own sources.
pub mod protocol {
    pub const MAX_POSITION: f64 = 86_400.0;
}
#[path = "../../../../crates/panorama-core/src/party/align.rs"]
mod align;
#[path = "../../../../crates/panorama-core/src/party/offset.rs"]
mod offset;
#[path = "../../../../crates/panorama-core/src/party/sound.rs"]
pub mod sound;

pub use align::SoundMatch;

/// The two halves, joined as the sessions join them.
#[derive(Default)]
pub struct Pair {
    printer: sound::Printer,
    aligner: align::Aligner,
}

impl Pair {
    pub fn host(&mut self, batch: &sound::SoundBatch) -> Option<sound::SoundPrint> {
        let print = self.printer.hear(batch)?;
        self.aligner.host(&print);
        Some(print)
    }

    pub fn guest(&mut self, batch: &sound::SoundBatch) -> SoundMatch {
        self.aligner.hear(batch);
        self.aligner.state()
    }
}
