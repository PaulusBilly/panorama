//! Finding the file that plays among an addon's new answer, once its link has run out. Debrid
//! links change with every lookup, and labels carry seeders, ages and cache marks that change
//! too, so every stream that may be the file is offered, the likeliest first.
use panorama_core::{
    addons::{StreamGroup, StreamSource, StreamState},
    party::PartyRelease,
};

/// Signs an addon prints before a number that changes between lookups: seeders and age.
const COUNTED: &[char] = &['👤', '👥', '🌱', '⇄', '📅', '⏰', '🕒', '⌛'];
/// The same in words.
const COUNTED_WORDS: &[&str] = &["seeders", "seeds", "peers", "age"];
/// Words for whether the provider has the file yet.
const CACHE_WORDS: &[&str] = &["cached", "uncached", "download", "instant"];

/// What tells `source` from its neighbours. Which addon it came from is not part of it.
struct Marks {
    release: PartyRelease,
    label: String,
}

impl Marks {
    fn of(group: &StreamGroup, source: &StreamSource) -> Self {
        let release = PartyRelease::of(group, source);
        let label = steady(&release.label);
        Self { release, label }
    }

    /// How surely `other` is the same file, `None` if nothing says it is or more speaks against
    /// it than for it.
    fn score(&self, other: &Self) -> Option<i32> {
        let (mine, theirs) = (&self.release, &other.release);
        // Points for a match, and off for a difference; neither when either side is silent.
        let compare = |same: Option<bool>, points, off: i32| match same {
            Some(true) => points,
            Some(false) => -off,
            None => 0,
        };
        let hash = |release: &PartyRelease| {
            (release.torrent.as_ref())
                .or(release.cached.as_ref())
                .cloned()
        };
        let same_torrent = hash(mine).zip(hash(theirs)).map(|(mine, theirs)| {
            mine.info_hash == theirs.info_hash
                && (mine.file_idx.zip(theirs.file_idx)).is_none_or(|(mine, theirs)| mine == theirs)
        });
        let labels = if mine.label.is_empty() {
            0
        } else if mine.label == theirs.label {
            20
        } else if !self.label.is_empty() && self.label == other.label {
            15
        } else {
            0
        };
        // A file may well be offered again from another torrent.
        let file = compare(same_torrent, 100, 30)
            + compare(same(&mine.file_name, &theirs.file_name), 40, 40)
            + compare(same(&mine.file_size, &theirs.file_size), 40, 60)
            + labels;
        // The same release group names a season's worth of files, so it only breaks ties.
        let group = compare(same(&mine.binge_group, &theirs.binge_group), 5, 0);
        (file > 0).then_some(file + group)
    }
}

fn same<T: PartialEq>(mine: &Option<T>, theirs: &Option<T>) -> Option<bool> {
    mine.as_ref()
        .zip(theirs.as_ref())
        .map(|(mine, theirs)| mine == theirs)
}

/// The words of `label` that hold between two lookups.
fn steady(label: &str) -> String {
    let mut words = Vec::new();
    let mut tokens = label.split_whitespace();
    while let Some(token) = tokens.next() {
        let word: String = token
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        let sign = token.contains(COUNTED);
        if sign || COUNTED_WORDS.contains(&word.as_str()) {
            // The number is stuck to the sign, or comes next.
            if !token.contains(|c: char| c.is_ascii_digit()) {
                tokens.next();
            }
        } else if !word.is_empty() && !CACHE_WORDS.contains(&word.as_str()) {
            words.push(word);
        }
    }
    words.join(" ")
}

/// The streams of `groups` that may be the file `playing` from `from`, the likeliest first and
/// equals in the addon's order.
pub(super) fn candidates<'a>(
    from: &StreamGroup,
    playing: &StreamSource,
    groups: &'a [StreamGroup],
) -> Vec<&'a StreamSource> {
    let wanted = Marks::of(from, playing);
    let mut found: Vec<_> = groups
        .iter()
        .filter(|group| group.addon == from.addon)
        .filter_map(|group| match &group.state {
            StreamState::Ready(streams) => Some((group, streams)),
            _ => None,
        })
        .flat_map(|(group, streams)| streams.iter().map(move |source| (group, source)))
        .filter_map(|(group, source)| Some((wanted.score(&Marks::of(group, source))?, source)))
        .collect();
    found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    found.into_iter().map(|(_, source)| source).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
    const OTHER: &str = "89abcdef0123456789abcdef0123456789abcdef";

    fn stream(url: &str, hints: serde_json::Value, label: &str) -> StreamSource {
        StreamSource {
            stream: serde_json::from_value(serde_json::json!({
                "url": url,
                "behaviorHints": hints,
            }))
            .unwrap(),
            name: Some("[TB⚡] Addon 1080p".into()),
            title: Some(label.into()),
            description: None,
        }
    }

    fn group(streams: Vec<StreamSource>) -> StreamGroup {
        StreamGroup {
            addon: serde_json::from_value("addon#0".into()).unwrap(),
            name: "Addon".into(),
            embedded: false,
            state: StreamState::Ready(streams),
        }
    }

    /// Which of `offered` may be `playing`, by where they stand.
    fn order(playing: &StreamSource, offered: Vec<StreamSource>) -> Vec<usize> {
        let groups = [group(offered)];
        let StreamState::Ready(streams) = &groups[0].state else {
            unreachable!();
        };
        candidates(&group(vec![]), playing, &groups)
            .into_iter()
            .map(|found| {
                streams
                    .iter()
                    .position(|source| std::ptr::eq(source, found))
                    .unwrap()
            })
            .collect()
    }

    fn plain(label: &str) -> StreamSource {
        stream("https://cdn.test/a", serde_json::json!({}), label)
    }

    #[test]
    fn a_label_whose_seeders_age_or_cache_mark_moved_still_matches() {
        let playing = plain("Film.1080p.WEB\n👤 140 💾 4.1 GB ⚙️ Site 📅 12d");
        let mut waiting = plain("Film.1080p.WEB\n👤 131 💾 4.1 GB ⚙️ Site 📅 13d");
        waiting.name = Some("[TB⏳] Addon 1080p".into());
        let offered = vec![
            plain("Film.2160p.WEB\n👤 140 💾 14.1 GB ⚙️ Site 📅 12d"),
            plain("Film.1080p.WEB\n👤140 💾 5.0 GB ⚙️ Site 📅 12d"),
            waiting,
        ];
        assert_eq!(order(&playing, offered), [2]);
        assert_eq!(steady("Seeders: 12 Film 1080p Cached"), "film 1080p");
    }

    #[test]
    fn streams_with_one_label_are_all_offered_and_the_right_file_leads() {
        let hints = |size: u64| serde_json::json!({ "videoSize": size });
        let playing = stream("https://cdn.test/a", hints(4_000), "Film 1080p");
        // Nothing but the label: each is worth a try, in the addon's order.
        let offered = vec![plain("Film 1080p"), plain("Film 1080p")];
        assert_eq!(order(&playing, offered), [0, 1]);
        // The size settles it.
        let offered = vec![
            stream("https://cdn.test/b", hints(9_000), "Film 1080p"),
            plain("Film 1080p"),
            stream("https://cdn.test/c", hints(4_000), "Film 1080p"),
        ];
        assert_eq!(order(&playing, offered), [2, 1]);
    }

    #[test]
    fn a_torrent_or_file_name_finds_the_file_under_another_label() {
        let resolve = |hash: &str, index: u16| {
            format!("https://torrentio.test/resolve/torbox/KEY/{hash}/null/{index}/Film.mkv")
        };
        let named = |name: &str| serde_json::json!({ "filename": name, "bingeGroup": "g" });
        let playing = stream(&resolve(HASH, 2), named("Film.mkv"), "Old label");
        let offered = vec![
            // Only the release group is the same.
            stream("https://cdn.test/x", named("Extras.mkv"), "Extras"),
            stream(&resolve(OTHER, 0), named("Film.mkv"), "New label"),
            stream(&resolve(HASH, 1), named("Extras.mkv"), "New label"),
            stream(&resolve(HASH, 2), named("Film.mkv"), "New label"),
        ];
        assert_eq!(order(&playing, offered), [3, 1]);
    }

    #[test]
    fn another_addons_streams_are_never_offered() {
        let playing = plain("Film 1080p");
        let mut other = group(vec![plain("Film 1080p")]);
        other.addon = serde_json::from_value("addon#1".into()).unwrap();
        assert!(candidates(&group(vec![]), &playing, &[other]).is_empty());
    }
}
