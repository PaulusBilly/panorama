//! How likely someone is speaking, through the film.
use super::{MAX_TIME, Micros};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActivityError {
    /// Steps outside 10 to 200 ms: too fine to be worth it, or too coarse to time a line by.
    Step,
    /// More than [`MAX_TIME`] of them.
    TooLong,
    /// A probability outside 0 to 1.
    Probability,
}

/// The chance of speech in equal steps from the start of the film, `None` where it wasn't heard.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeechActivity {
    step: Micros,
    heard: Vec<Option<f32>>,
}

impl SpeechActivity {
    pub fn new(step: Micros, heard: Vec<Option<f32>>) -> Result<Self, ActivityError> {
        if !(10_000..=200_000).contains(&step.0) {
            return Err(ActivityError::Step);
        }
        if heard.len() as i64 > MAX_TIME.0 / step.0 {
            return Err(ActivityError::TooLong);
        }
        if heard.iter().flatten().any(|p| !(0.0..=1.0).contains(p)) {
            return Err(ActivityError::Probability);
        }
        Ok(Self { step, heard })
    }

    pub(super) fn step_secs(&self) -> f64 {
        self.step.secs()
    }

    pub(super) fn heard(&self) -> &[Option<f32>] {
        &self.heard
    }
}
