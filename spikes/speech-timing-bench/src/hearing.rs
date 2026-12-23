//! Ways to guess when someone speaks from eight band levels every 50 ms.

type Estimate = fn(&[[f32; 8]]) -> Vec<f32>;

pub const ESTIMATES: [(&str, Estimate); 3] =
    [("loudness", loudness), ("bands", bands), ("rhythm", rhythm)];

/// Seconds each way that a level is compared with, in steps.
const AROUND: usize = 100;

/// How far each value is above the quiet of the seconds around it.
fn above(values: &[f32], share: f32) -> Vec<f32> {
    let floor: Vec<f32> = (0..values.len())
        .step_by(10)
        .map(|at| {
            let mut near =
                values[at.saturating_sub(AROUND)..(at + AROUND).min(values.len())].to_vec();
            near.sort_by(f32::total_cmp);
            near[((near.len() - 1) as f32 * share) as usize]
        })
        .collect();
    values
        .iter()
        .enumerate()
        .map(|(at, value)| value - floor[at / 10])
        .collect()
}

fn chance(value: f32, middle: f32, spread: f32) -> f32 {
    1.0 / (1.0 + (-(value - middle) / spread).exp())
}

fn loudness(frames: &[[f32; 8]]) -> Vec<f32> {
    let whole: Vec<f32> = frames
        .iter()
        .map(|bands| {
            10.0 * bands
                .iter()
                .map(|db| 10f32.powf(db / 10.0))
                .sum::<f32>()
                .log10()
        })
        .collect();
    above(&whole, 0.2)
        .into_iter()
        .map(|db| chance(db, 9.0, 3.0))
        .collect()
}

/// Speech lifts most bands together; a note or a rumble lifts one or two.
fn lift(frames: &[[f32; 8]]) -> Vec<f32> {
    let bands: Vec<Vec<f32>> = (0..8)
        .map(|band| {
            above(
                &frames.iter().map(|frame| frame[band]).collect::<Vec<_>>(),
                0.2,
            )
        })
        .collect();
    (0..frames.len())
        .map(|at| {
            let mut lifts: Vec<f32> = bands.iter().map(|band| band[at].min(25.0)).collect();
            lifts.sort_by(f32::total_cmp);
            lifts[2..6].iter().sum::<f32>() / 4.0
        })
        .collect()
}

fn bands(frames: &[[f32; 8]]) -> Vec<f32> {
    lift(frames)
        .into_iter()
        .map(|db| chance(db, 8.0, 3.0))
        .collect()
}

/// The same, where the level also rises and falls a few times a second, as syllables do.
fn rhythm(frames: &[[f32; 8]]) -> Vec<f32> {
    let lift = lift(frames);
    let moves: Vec<f32> = (0..lift.len())
        .map(|at| {
            let near = &lift[at.saturating_sub(6)..(at + 7).min(lift.len())];
            let mean = near.iter().sum::<f32>() / near.len() as f32;
            (near.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / near.len() as f32).sqrt()
        })
        .collect();
    lift.iter()
        .zip(&moves)
        .map(|(db, moves)| chance(*db, 8.0, 3.0) * chance(*moves, 2.5, 0.8))
        .collect()
}
