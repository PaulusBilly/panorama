//! How well a line of dialogue fits if it starts at each moment of the film. Cues and speech both
//! become one of these, so a subtitle is matched and judged the same way against either.
use super::SpeechActivity;

/// Seconds between the moments kept.
const FINE: f64 = 0.02;
/// Seconds between the moments the search tries. Every fifth fine one.
pub(super) const COARSE: f64 = 0.1;
const FINE_PER_COARSE: usize = 5;
/// How far a translated line may start from the original's and still count, a little.
const NEAR: f64 = 0.4;
/// The film around a moment that its score is measured against, each way. Without this, lines
/// falling anywhere in a busy scene would look like a match.
const AROUND: f64 = 10.0;
/// Beyond this from any line, a reference says nothing: its film may have no one speaking, or a
/// song it leaves out.
const SILENT: f64 = 15.0;
/// The speech compared before and after a moment.
const BEFORE: f64 = 0.6;
const AFTER: f64 = 0.8;

pub(super) struct Profile {
    /// Zero on average through any stretch of the film, and zero where `known` isn't.
    fine: Vec<f32>,
    coarse: Vec<f32>,
    known: Vec<bool>,
    /// How far the scores spread, which is what chance alone gives a line.
    pub(super) spread: f64,
}

impl Profile {
    /// From when each line of a track that is right starts.
    pub(super) fn of_lines(starts: &[f64]) -> Self {
        let last = starts.last().copied().unwrap_or(0.0);
        let len = ((last + SILENT) / FINE) as usize + 1;
        let mut raw = vec![0.0f32; len];
        let mut known = vec![false; len];
        for &start in starts {
            let near = |reach: f64| {
                let from = ((start - reach) / FINE).ceil().max(0.0) as usize;
                from..(((start + reach) / FINE) as usize + 1).min(len)
            };
            for i in near(NEAR) {
                let fit = 1.0 - (i as f64 * FINE - start).abs() / NEAR;
                raw[i] = raw[i].max(fit as f32);
            }
            known[near(SILENT)].fill(true);
        }
        // What came before the first line or after the last may not have been read yet.
        let first = starts
            .first()
            .map_or(0, |first| ((first - NEAR) / FINE).max(0.0) as usize);
        known[..first].fill(false);
        let end = (((last + NEAR) / FINE) as usize + 1).min(len);
        known[end..].fill(false);
        Self::new(&raw, known)
    }

    /// From where speech begins: likelier after a moment than before it.
    pub(super) fn of_speech(activity: &SpeechActivity) -> Self {
        let step = activity.step_secs();
        let heard = activity.heard();
        let mut sum = vec![0.0f64; heard.len() + 1];
        let mut unheard = vec![0u32; heard.len() + 1];
        for (i, p) in heard.iter().enumerate() {
            sum[i + 1] = sum[i] + f64::from(p.unwrap_or(0.0));
            unheard[i + 1] = unheard[i] + u32::from(p.is_none());
        }
        // The probability summed up to a time, which may fall inside a step.
        let up_to = |time: f64| {
            let at = time / step;
            let i = (at as usize).min(heard.len());
            let part = heard.get(i).copied().flatten().unwrap_or(0.0);
            sum[i] + f64::from(part) * (at - i as f64)
        };
        let len = (heard.len() as f64 * step / FINE) as usize;
        let mut raw = vec![0.0f32; len];
        let mut known = vec![false; len];
        for i in 0..len {
            let at = i as f64 * FINE;
            let (from, to) = (at - BEFORE, at + AFTER);
            let last = (to / step).ceil() as usize;
            if from < 0.0 || last > heard.len() || unheard[last] != unheard[(from / step) as usize]
            {
                continue;
            }
            let (now, before, after) = (up_to(at), up_to(from), up_to(to));
            raw[i] = (((after - now) / AFTER - (now - before) / BEFORE) * step) as f32;
            known[i] = true;
        }
        Self::new(&raw, known)
    }

    fn new(raw: &[f32], known: Vec<bool>) -> Self {
        let mut sum = vec![0.0f64; raw.len() + 1];
        let mut count = vec![0u32; raw.len() + 1];
        for i in 0..raw.len() {
            sum[i + 1] = sum[i] + if known[i] { f64::from(raw[i]) } else { 0.0 };
            count[i + 1] = count[i] + u32::from(known[i]);
        }
        let around = (AROUND / FINE) as usize;
        let fine: Vec<f32> = (0..raw.len())
            .map(|i| {
                if !known[i] {
                    return 0.0;
                }
                let (from, to) = (i.saturating_sub(around), (i + around).min(raw.len()));
                let mean = (sum[to] - sum[from]) / f64::from(count[to] - count[from]);
                raw[i] - mean as f32
            })
            .collect();
        let squares: f64 = fine.iter().map(|&v| f64::from(v) * f64::from(v)).sum();
        let all = f64::from(count[raw.len()]).max(1.0);
        Self {
            coarse: fine.iter().step_by(FINE_PER_COARSE).copied().collect(),
            spread: (squares / all).sqrt().max(1e-6),
            known,
            fine,
        }
    }

    /// How a line starting at `time` fits, or `None` where the reference says nothing.
    pub(super) fn score(&self, time: f64) -> Option<f64> {
        let at = time / FINE;
        if at < 0.0 {
            return None;
        }
        let i = at as usize;
        if !*self.known.get(i)? {
            return None;
        }
        let next = self.fine.get(i + 1).copied().unwrap_or(0.0);
        let part = at - i as f64;
        Some(f64::from(self.fine[i]) * (1.0 - part) + f64::from(next) * part)
    }

    /// Adds a line's score at every coarse offset: `scores[0]` is for a line starting at `time`,
    /// which may be before the film does.
    pub(super) fn add(&self, time: f64, scores: &mut [f32]) {
        let first = (time / COARSE).round() as i64;
        let skip = (-first).max(0) as usize;
        let from = first.max(0) as usize;
        let (Some(scores), Some(coarse)) = (scores.get_mut(skip..), self.coarse.get(from..)) else {
            return;
        };
        for (score, fit) in scores.iter_mut().zip(coarse) {
            *score += fit;
        }
    }
}
