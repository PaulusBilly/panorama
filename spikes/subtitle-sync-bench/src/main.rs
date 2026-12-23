//! Runs every case over the tuning seeds and the held-out ones, and prints a table for each.
use std::{env, time::Instant};

use subtitle_sync_bench::{
    cases::{CASES, Case, Group, Reference, Trial, timing},
    score::{IN_TIME, Outcome, percentile, score},
    subtitle_sync::{Verdict, align, align_speech},
};

/// Where each set's seeds start, far enough apart that they never meet.
const SETS: [(&str, u64); 2] = [("Tuning", 0), ("Held-out", 1 << 32)];

struct Row<'a> {
    case: &'a Case,
    outcomes: Vec<Outcome>,
    /// How far out lines are after a repair, in the first, middle and last third of the film.
    errors: [Vec<f64>; 3],
    millis: Vec<f64>,
}

fn timed(trial: &Trial) -> (Verdict, f64) {
    let started = Instant::now();
    let subject = trial.subtitle.track();
    let verdict = match &trial.reference {
        Reference::Cues(cues) => align(cues, subject, &|| false),
        Reference::Speech(activity) => align_speech(activity, subject, &|| false),
    };
    (verdict, started.elapsed().as_secs_f64() * 1e3)
}

fn run(case: &Case, number: u64, seeds: u64, first: u64, explain: bool) -> Row<'_> {
    let mut row = Row {
        case,
        outcomes: Vec::new(),
        errors: Default::default(),
        millis: Vec::new(),
    };
    for seed in 0..seeds * case.weight {
        let trial = case.trial(first + number * 100_000 + seed);
        let (verdict, millis) = timed(&trial);
        row.millis.push(millis);
        let scored = score(&trial.truth, &trial.subtitle, &verdict);
        if explain {
            let out = scored.errors.iter().filter(|e| **e >= IN_TIME).count();
            println!(
                "{} {seed}: {:?}, {out} of {} lines out, {verdict:?}",
                case.name,
                scored.outcome,
                scored.errors.len()
            );
        }
        row.outcomes.push(scored.outcome);
        if matches!(verdict, Verdict::Aligned { .. }) && !scored.errors.is_empty() {
            let third = scored.errors.len().div_ceil(3);
            for (all, part) in row.errors.iter_mut().zip(scored.errors.chunks(third)) {
                all.extend(part);
            }
        }
    }
    row
}

impl Row<'_> {
    fn count(&self, outcome: Outcome) -> usize {
        self.outcomes
            .iter()
            .filter(|&&each| each == outcome)
            .count()
    }

    fn print(&self) {
        let counts = [
            Outcome::Repaired,
            Outcome::Changed,
            Outcome::Harmful,
            Outcome::Abstained,
            Outcome::Untouched,
        ]
        .map(|outcome| match self.count(outcome) {
            0 => "·".to_owned(),
            count => count.to_string(),
        })
        .join(" | ");
        let errors = self
            .errors
            .each_ref()
            .map(|errors| {
                if errors.is_empty() {
                    return "·".to_owned();
                }
                let [half, most] = [0.5, 0.95].map(|at| percentile(errors, at) * 1e3);
                format!("{half:.0} / {most:.0}")
            })
            .join(" | ");
        println!(
            "| {} | {} | {counts} | {errors} | {:.0} / {:.0} |",
            self.case.name,
            self.outcomes.len(),
            percentile(&self.millis, 0.5),
            percentile(&self.millis, 1.0),
        );
    }
}

fn targets(rows: &[Row]) {
    let total = |group: Group, outcomes: &[Outcome]| -> (usize, usize) {
        let rows = rows.iter().filter(|row| row.case.group == group);
        rows.fold((0, 0), |(hits, all), row| {
            let found: usize = outcomes.iter().map(|o| row.count(*o)).sum();
            (hits + found, all + row.outcomes.len())
        })
    };
    let met = |met: bool| if met { "met" } else { "MISSED" };

    let changed = [Outcome::Repaired, Outcome::Changed, Outcome::Harmful];
    let (wrong, all) = total(Group::Wrong, &changed);
    println!(
        "- Another film's subtitle moved, target 0: {wrong} of {all}, {}.",
        met(wrong == 0)
    );
    let (left, all) = total(Group::Right, &[Outcome::Abstained, Outcome::Untouched]);
    println!(
        "- Right subtitles left alone, target 99%: {left} of {all}, {}.",
        met(left as f64 >= 0.99 * all as f64)
    );
    let errors: Vec<f64> = rows
        .iter()
        .filter(|row| row.case.group == Group::Global)
        .flat_map(|row| row.errors.iter().flatten().copied())
        .collect();
    let most = percentile(&errors, 0.95);
    let (repaired, all) = total(Group::Global, &[Outcome::Repaired]);
    println!(
        "- One offset and rate, 95th percentile error, target under 250 ms: {:.0} ms, {}. {repaired} of {all} repaired.",
        most * 1e3,
        met(most < IN_TIME)
    );
    let harmful: usize = rows.iter().map(|row| row.count(Outcome::Harmful)).sum();
    let all: usize = rows.iter().map(|row| row.outcomes.len()).sum();
    println!("- Harmful in any case: {harmful} of {all}.");
}

/// How long long films take, one after another so that each sees the same machine.
fn speed() {
    const RUNS: usize = 25;
    println!("\n## Time, {RUNS} runs each\n");
    println!("| | Lines | Outcome | Median, ms | Range, ms |\n|---|---:|---|---:|---:|");
    let trials = timing();
    let mut millis = [const { Vec::new() }; 4];
    for _ in 0..RUNS {
        for ((_, trial), millis) in trials.iter().zip(&mut millis) {
            millis.push(timed(trial).1);
        }
    }
    for ((name, trial), millis) in trials.iter().zip(&millis) {
        let outcome = score(&trial.truth, &trial.subtitle, &timed(trial).0).outcome;
        println!(
            "| {name} | {} | {outcome:?} | {:.1} | {:.1} to {:.1} |",
            trial.subtitle.track().cues().len(),
            percentile(millis, 0.5),
            percentile(millis, 0.0),
            percentile(millis, 1.0)
        );
    }
}

/// `[seeds] [part of a case's name] [tuning|held-out]`. With a name it prints every verdict too.
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let seeds = args
        .first()
        .map_or(20, |n| n.parse().expect("a number of seeds"));
    let name = args.get(1).map_or("", String::as_str);
    let only = args.get(2).map_or("", String::as_str);
    for (set, first) in SETS {
        if !set.to_lowercase().starts_with(only) {
            continue;
        }
        let rows: Vec<Row> = CASES
            .iter()
            .zip(0..)
            .filter(|(case, _)| case.name.contains(name))
            .map(|(case, number)| run(case, number, seeds, first, !name.is_empty()))
            .collect();
        println!("\n## {set} seeds\n");
        println!(
            "| Case | Trials | Repaired | Changed | Harmful | Unsure | Said right | Start, ms | Middle, ms | End, ms | Time, ms |"
        );
        println!("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
        for row in &rows {
            row.print();
        }
        println!();
        targets(&rows);
    }
    if name.is_empty() {
        speed();
    }
}
