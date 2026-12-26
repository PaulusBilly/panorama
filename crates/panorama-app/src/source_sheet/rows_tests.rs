use super::*;
use crate::{fixtures, performance::Taste};
use std::sync::Arc;

fn listed(groups: Vec<StreamGroup>, sources: SourcePrefs) -> Listed {
    Listed {
        groups: Arc::new(groups),
        taste: Taste {
            sources,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn fixture(sources: SourcePrefs) -> Listed {
    listed(fixtures::player_groups(), sources)
}

/// A link as AIOStreams answers it.
fn link(name: &str, description: &str, file: Option<&str>) -> StreamSource {
    let mut stream = serde_json::json!({"url": "https://fixture.invalid/a.mkv"});
    if let Some(file) = file {
        stream["behaviorHints"] = serde_json::json!({ "filename": file });
    }
    StreamSource {
        stream: serde_json::from_value(stream).unwrap(),
        name: Some(name.into()),
        title: Some(description.into()),
        description: Some(description.into()),
    }
}

fn aio(name: &str, description: &str, file: Option<&str>) -> Row {
    let source = link(name, description, file);
    row(SourceRef::default(), "AIOStreams", &source)
}

const FILE: &str = "Aftersun.2022.2160p.WEB-DL.DV.HDR10.DDP5.1.Atmos.H.265-GROUP.mkv";

#[test]
fn a_row_says_the_quality_size_addon_and_state() {
    let (rows, hidden) = rows(&fixture(SourcePrefs::default()), false);
    assert_eq!((rows.len(), hidden), (5, 0));
    let first = &rows[0];
    assert_eq!((first.quality, first.range), ("4K", Some("HDR")));
    assert_eq!(first.size.as_deref(), Some("14.2 GB"));
    assert_eq!(first.detail, "Fixture Streams · Aftersun 2160p HDR DDP5.1");
    assert_eq!(first.extra, None);
    let sized = |size: &str| {
        let has = |row: &&Row| row.size.as_deref() == Some(size);
        rows.iter().find(has).unwrap()
    };
    let remux = sized("29.2 GB");
    assert_eq!(remux.state, Some((Tone::Positive, "Ready")));
    assert_eq!(remux.detail, "Fixture Streams · Remux · Aftersun (2022)");
    assert_eq!(
        remux.extra.as_deref(),
        Some("AVC · DD · DTS-HD MA 5.1 · TB")
    );
    let torrent = sized("4.2 GB");
    assert_eq!(torrent.state, Some((Tone::Neutral, "Torrent")));
    assert_eq!(
        torrent.detail,
        "Fixture Streams · 128 seeders · Aftersun 1080p BluRay x265"
    );
    assert_eq!(torrent.extra, None);
}

#[test]
fn aiostreams_rows_say_each_fact_once_whatever_its_formatter() {
    let gdrive = aio(
        "[TB⚡] Torrentio 2160p",
        "🎥 WEB-DL 🎞️ HEVC 🏷️ GROUP\n📺 HDR10 | DV 🎧 Atmos | DD+ 🔊 5.1\n📦 14.2 GB ⏱️ 1h 42m 👥 120 📅 3d 🔍 RARBG\n🌎 English | French 📝 Dutch\n📁 Aftersun/x.mkv",
        Some(FILE),
    );
    assert_eq!((gdrive.quality, gdrive.range), ("4K", Some("Dolby Vision")));
    assert_eq!(gdrive.size.as_deref(), Some("14.2 GB"));
    assert_eq!(gdrive.state, Some((Tone::Positive, "Ready")));
    assert_eq!(gdrive.detail, format!("AIOStreams · TB Torrentio · {FILE}"));
    assert_eq!(
        gdrive.extra.as_deref(),
        Some("HEVC · Atmos · DD+ · 5.1 · RARBG · English · French")
    );

    let prism = aio(
        "🔥4K UHD",
        "🎬 Aftersun (2022)\n🎥 WEB-DL 🎞️ HEVC\n🎧 Atmos | DD+ 🔊 5.1 🇬🇧 / 🇫🇷\n📦 14.2 GB 🌱 12\n❌ Not Ready (RD) 🔍Comet",
        Some(FILE),
    );
    assert_eq!(prism.state, Some((Tone::Caution, "Not ready")));
    assert_eq!(prism.detail, format!("AIOStreams · {FILE}"));
    assert_eq!(
        prism.extra.as_deref(),
        Some("HEVC · Atmos · DD+ · 5.1 · GB / FR · RD · Comet")
    );

    let torbox = aio(
        "AIOStreams (Instant TB) (1080p)",
        "Quality: BluRay\nName: Aftersun 2022 1080p BluRay\nSize: 6.8 GB | Source: RARBG | Duration: 1:42:00\nLanguages: English | Subtitles: Dutch\nMessage: N/A",
        None,
    );
    assert_eq!((torbox.quality, torbox.range), ("1080p", None));
    assert_eq!(torbox.state, Some((Tone::Positive, "Ready")));
    assert_eq!(
        torbox.detail,
        "AIOStreams · TB · Aftersun 2022 1080p BluRay"
    );
    assert_eq!(torbox.extra.as_deref(), Some("RARBG · English"));

    let tamtaro = aio(
        "1080P\u{200D}\u{200D} ⏳ \u{200D} ⁽ᵖ²ᵖ⁾",
        "Aftersun (2022)\n▣ AVC ♬ DTS-HD MA 5.1\n◈ 14.2 / 58.1 GB · 18.4 ᴹᵇᵖˢ\n⇄ 31❦",
        None,
    );
    assert_eq!(tamtaro.state, Some((Tone::Caution, "Not ready")));
    assert_eq!(tamtaro.detail, "AIOStreams · Aftersun (2022)");
    assert_eq!(tamtaro.extra.as_deref(), Some("AVC · DTS-HD MA 5.1"));
}

#[test]
fn a_row_reads_untrusted_text_as_one_plain_line() {
    let row = aio(
        "\u{202E}[TB⚡]\u{0007} Evil\n\n2160p",
        &format!("🎧 At\u{200B}mos\n🔍 {}", "x".repeat(5000)),
        Some("Aftersun\u{202E}.2160p\n.mkv"),
    );
    for text in [&row.detail, row.extra.as_ref().unwrap(), &row.spoken()] {
        assert!(!text.contains(|c: char| c.is_control() || c == '\u{202E}' || c == '\u{200B}'));
        assert!(text.chars().count() <= 3 * LINE);
    }
    assert_eq!(row.detail, "AIOStreams · TB Evil · Aftersun.2160p .mkv");
    // Nothing at all still makes a row.
    let bare = aio("", "", None);
    assert_eq!(bare.quality, "Unknown quality");
    assert_eq!((bare.detail.as_str(), bare.extra), ("AIOStreams", None));
}

#[test]
fn hidden_sources_are_counted_and_come_last_when_shown() {
    let prefs = SourcePrefs {
        max_gb: 10,
        hide_torrents: true,
        ..Default::default()
    };
    let (kept, hidden) = rows(&fixture(prefs.clone()), false);
    assert_eq!((kept.len(), hidden), (2, 3));
    let (all, hidden) = rows(&fixture(prefs), true);
    assert_eq!((all.len(), hidden), (5, 3));
    assert_eq!(all[..2], kept[..]);
}

#[test]
fn a_duplicate_is_hidden_and_the_chosen_copy_is_the_one_shown() {
    let mut copy = link("[TB⚡] 1080p", "Film 1080p", Some("Film.mkv"));
    copy.stream.behavior_hints.video_size = Some(900);
    let mut group = fixtures::player_groups().remove(0);
    group.state = StreamState::Ready(vec![copy]);
    let prefs = SourcePrefs {
        dedupe: true,
        ..Default::default()
    };
    let mut listed = listed(vec![group.clone(), group], prefs);
    let sources = |listed: &Listed, all| {
        let (rows, hidden) = rows(listed, all);
        let groups: Vec<_> = rows.iter().map(|row| row.source.group).collect();
        (groups, hidden)
    };
    assert_eq!(sources(&listed, false), (vec![0], 1));
    let second = SourceRef {
        group: 1,
        stream: 0,
    };
    listed.selected = Some(second);
    assert_eq!(sources(&listed, false), (vec![1], 1));
    assert_eq!(sources(&listed, true), (vec![1, 0], 1));
}

#[test]
fn the_summary_names_an_addon_that_keeps_its_own_order() {
    let named = |id: &str, name: &str| StreamGroup {
        addon: serde_json::from_value(format!("{id}#0").into()).unwrap(),
        name: name.into(),
        embedded: false,
        state: StreamState::Ready(vec![link("[TB⚡] 1080p", "Film 1080p", None)]),
    };
    let aio = named("aiostreams", "AIOStreams");
    let other = named("other", "Comet");
    let says = |groups: &[StreamGroup], prefs: &SourcePrefs| {
        summary(groups.len(), &listed(groups.to_vec(), prefs.clone()))
    };
    let mut prefs = SourcePrefs::default();
    assert_eq!(
        says(std::slice::from_ref(&aio), &prefs),
        "1 source, recommended first"
    );
    prefs.set_order(&aio, Order::Addon);
    let one = std::slice::from_ref;
    assert_eq!(says(one(&other), &prefs), "1 source, recommended first");
    assert_eq!(says(one(&aio), &prefs), "1 source, in AIOStreams’ order");
    let both = [aio, other];
    assert_eq!(
        says(&both, &prefs),
        "2 sources, recommended first · AIOStreams in its own order"
    );
    prefs.set_order(&both[1], Order::Smallest);
    assert_eq!(
        says(&both, &prefs),
        "2 sources, recommended first · 2 addons in their own order"
    );
    prefs.set_order(&both[0], Order::Recommended);
    assert_eq!(
        says(&both, &prefs),
        "2 sources, recommended first · Comet: Smallest first"
    );
}

#[test]
fn only_addons_with_sources_can_be_ordered_and_copies_share_one() {
    let mut groups = fixtures::player_groups();
    let mut copy = groups[0].clone();
    copy.addon = serde_json::from_value("fixture#9".into()).unwrap();
    copy.name = "Fixture Streams 2".into();
    groups.push(copy);
    // The empty and the failed addon have nothing to put in order.
    let names: Vec<_> = addons(&groups)
        .into_iter()
        .map(|addon| addon.name)
        .collect();
    assert_eq!(names, ["Fixture Streams, Fixture Streams 2"]);
}
