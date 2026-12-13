//! Synthetic addon answers in the real types, shaped like an aggregator's: a long name, a
//! multi-line description, a long signed-looking link and behavior hints.
use crate::addons::{StreamGroup, StreamSource, StreamState};

/// An aggregator's full answer, a mid-size addon and a small one.
pub const ROWS: [usize; 3] = [200, 40, 10];

pub fn groups(video: &str, rows: &[usize]) -> Vec<StreamGroup> {
    rows.iter()
        .enumerate()
        .map(|(addon, rows)| StreamGroup {
            addon: serde_json::from_value(format!("synthetic{addon}#0").into()).unwrap(),
            name: format!("Synthetic {addon}"),
            state: StreamState::Ready((0..*rows).map(|row| source(video, addon, row)).collect()),
        })
        .collect()
}

fn source(video: &str, addon: usize, row: usize) -> StreamSource {
    let title = format!("Synthetic.Title.{video}.2024.2160p.WEB-DL.DDP5.1.DV.HDR.H.265-GROUP{row}");
    let name = format!("[SYN{addon}] 4K HDR");
    let description = format!(
        "{title}.mkv\nsize 18.{row} GB · seeds {row} · 24.1 Mbps\nEnglish / Spanish / French / \
         German\nHEVC · 10-bit · Dolby Vision · Atmos\nsource synthetic{addon}"
    );
    let token = format!("{row:08x}").repeat(40);
    let stream = serde_json::from_value(serde_json::json!({
        "url": format!("https://media.invalid/{addon}/{token}/{title}.mkv"),
        "name": name,
        "description": description,
        "behaviorHints": {
            "bingeGroup": format!("synthetic{addon}|2160p|{row}"),
            "filename": format!("{title}.mkv"),
            "videoSize": 18_000_000_000_u64 + row as u64,
        },
    }))
    .unwrap();
    StreamSource {
        stream,
        name: Some(name),
        title: Some(description.clone()),
        description: Some(description),
    }
}

pub fn rows(groups: &[StreamGroup]) -> usize {
    let ready = groups.iter().map(|group| match &group.state {
        StreamState::Ready(rows) => rows.len(),
        _ => 0,
    });
    ready.sum()
}
