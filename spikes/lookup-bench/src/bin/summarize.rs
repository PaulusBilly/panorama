//! Pools the runs' samples into Markdown tables: `summarize <samples.csv>...`.
//! `runs` is the lowest and highest per-run median, so a noisy run shows.
use std::collections::BTreeMap;

use lookup_bench::stats::percentile;

fn show(value: f64) -> String {
    match value.abs() {
        v if v == v.trunc() && v < 1e6 => format!("{value:.0}"),
        v if v >= 100.0 => format!("{value:.0}"),
        v if v >= 10.0 => format!("{value:.1}"),
        v if v >= 1.0 => format!("{value:.2}"),
        _ => format!("{value:.3}"),
    }
}

fn main() {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    assert!(!paths.is_empty(), "usage: summarize <samples.csv>...");
    // Cases, metrics and variants keep the order they were measured in.
    let mut order: Vec<(String, String, String)> = vec![];
    let mut samples = BTreeMap::<(String, String, String), Vec<Vec<f64>>>::new();
    for (run, path) in paths.iter().enumerate() {
        for line in std::fs::read_to_string(path).unwrap().lines().skip(1) {
            let mut fields = line.split(',').map(str::to_owned);
            let mut next = || fields.next().unwrap();
            let (case, variant, metric, value) = (next(), next(), next(), next());
            let key = (case, metric, variant);
            let runs = samples.entry(key.clone()).or_insert_with(|| {
                order.push(key);
                vec![vec![]; paths.len()]
            });
            runs[run].push(value.parse().unwrap());
        }
    }
    let mut cases: Vec<&str> = vec![];
    for (case, ..) in &order {
        if !cases.contains(&case.as_str()) {
            cases.push(case);
        }
    }
    for case in cases {
        println!("\n### {case}\n");
        println!("| metric | variant | median | p95 | max | samples | runs |");
        println!("|---|---|---|---|---|---|---|");
        let mut metrics: Vec<&str> = vec![];
        for (_, metric, _) in order.iter().filter(|(c, ..)| c == case) {
            if !metrics.contains(&metric.as_str()) {
                metrics.push(metric);
            }
        }
        for metric in metrics {
            let rows = order.iter().filter(|(c, m, _)| c == case && m == metric);
            for key in rows {
                let runs = &samples[key];
                let sorted = |mut values: Vec<f64>| {
                    values.sort_by(f64::total_cmp);
                    values
                };
                let all = sorted(runs.concat());
                let medians = runs.iter().filter(|run| !run.is_empty());
                let medians = sorted(
                    medians
                        .map(|run| percentile(&sorted(run.clone()), 50.0))
                        .collect(),
                );
                // A 95th percentile of a few samples is just the maximum.
                let tail = if all.len() >= 20 {
                    show(percentile(&all, 95.0))
                } else {
                    "–".into()
                };
                println!(
                    "| {metric} | {} | {} | {tail} | {} | {} | {}–{} |",
                    key.2,
                    show(percentile(&all, 50.0)),
                    show(all[all.len() - 1]),
                    all.len(),
                    show(medians[0]),
                    show(medians[medians.len() - 1]),
                );
            }
        }
    }
}
