//! Which file of a torrent to play.

use super::{TorrentError, TorrentSource};
use regex::{Regex, RegexBuilder};
use std::{path::Path, sync::LazyLock};

const VIDEO_EXTENSIONS: &[&str] = &[
    "mkv", "mp4", "avi", "mov", "webm", "m4v", "ts", "m2ts", "mpg", "mpeg", "wmv",
];

/// The addon's `fileIdx` when it names a file; otherwise, among the video files, the largest
/// one matching the addon's `fileMustInclude`, then the largest one named for the episode
/// being played. Without an episode it is the largest video, as Stremio's streaming server
/// chooses. With one, a pack that names no such episode is an error: the largest file in it is
/// some other episode.
pub(super) fn choose(
    files: &[(std::path::PathBuf, u64)],
    source: &TorrentSource,
) -> Result<usize, TorrentError> {
    if let Some(index) = source.file_idx {
        return files
            .get(index)
            .filter(|(_, size)| *size > 0)
            .map(|_| index)
            .ok_or(TorrentError::InvalidSource);
    }
    let videos: Vec<(usize, String, u64)> = files
        .iter()
        .enumerate()
        .filter(|(_, (path, size))| *size > 0 && is_video(path))
        .map(|(index, (path, size))| (index, path.to_string_lossy().replace('\\', "/"), *size))
        .collect();
    let largest = |matches: &dyn Fn(&str) -> bool| {
        videos
            .iter()
            .filter(|(_, path, _)| matches(path))
            .max_by_key(|(_, _, size)| *size)
            .map(|(index, _, _)| *index)
    };
    let patterns: Vec<Regex> = source
        .file_must_include
        .iter()
        .filter_map(|pattern| pattern_regex(pattern))
        .collect();
    if !patterns.is_empty()
        && let Some(index) = largest(&|path| patterns.iter().any(|regex| regex.is_match(path)))
    {
        return Ok(index);
    }
    if let Some((season, number)) = source.episode {
        // An OVA or a trailer numbered beside the episodes is none of them.
        let extra = |path: &str| season != 0 && is_extra(path);
        if let Some(index) = largest(&|path| {
            if extra(path) {
                return false;
            }
            let found = Episodes::of(path);
            found.season == Some(season) && found.numbers.contains(&number)
        }) {
            return Ok(index);
        }
        // Specials have numbers of their own, which a file without a season never means.
        if season != 0 {
            // Counted from the show's start: "Show - 13.mkv", or "S01E13" where the group files
            // the whole show under one season.
            let counted =
                |found: &Episodes| found.season.is_none_or(|named| named == 1 && season > 1);
            let by_absolute = || {
                let absolute = source.absolute.filter(|absolute| *absolute != number)?;
                largest(&|path| {
                    let found = Episodes::of(path);
                    !extra(path) && counted(&found) && found.numbers.contains(&absolute)
                })
            };
            let by_number = || {
                largest(&|path| {
                    let found = Episodes::of(path);
                    !extra(path) && found.season.is_none() && found.numbers.contains(&number)
                })
            };
            // A pack numbered past the season's end holds more than this season, and only the
            // count from the start names the right one. Within it, "01" is this season's first.
            let past_season = source.season_length.is_none_or(|length| {
                videos.iter().any(|(_, path, _)| {
                    let found = Episodes::of(path);
                    !extra(path)
                        && counted(&found)
                        && found.numbers.iter().any(|number| *number > length)
                })
            });
            let found = if past_season {
                by_absolute().or_else(by_number)
            } else {
                by_number().or_else(by_absolute)
            };
            if let Some(index) = found {
                return Ok(index);
            }
        }
        return match videos.as_slice() {
            [] => Err(TorrentError::NoVideoFile),
            // One video naming no episode leaves nothing to mistake it for. A bare number at
            // the end may well be the title's own: "The 100".
            [(index, path, _)] if Episodes::of(path).names_no_episode() => Ok(*index),
            _ => Err(TorrentError::EpisodeNotFound),
        };
    }
    largest(&|_| true).ok_or(TorrentError::NoVideoFile)
}

/// A bonus video by its name. One marked `S01E02` or `1x02` says what it is itself.
fn is_extra(path: &str) -> bool {
    let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    !SEASON_EPISODE.is_match(name) && !CROSS.is_match(name) && EXTRA.is_match(stem)
}

fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| VIDEO_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// A `fileMustInclude` pattern: a regular expression, or one written the JavaScript way as
/// `/pattern/flags`. A pattern that doesn't compile is matched as plain text.
fn pattern_regex(pattern: &str) -> Option<Regex> {
    let (body, insensitive) = match pattern
        .strip_prefix('/')
        .and_then(|rest| rest.rsplit_once('/'))
    {
        Some((body, flags)) if flags.chars().all(|flag| flag.is_ascii_alphabetic()) => {
            (body.to_owned(), flags.contains('i'))
        }
        _ => (pattern.to_owned(), false),
    };
    let build = |body: &str| {
        RegexBuilder::new(body)
            .case_insensitive(insensitive)
            .size_limit(1 << 20)
            .build()
    };
    build(&body).or_else(|_| build(&regex::escape(&body))).ok()
}

/// The season and episode numbers a file's path names.
#[derive(Debug, Default, PartialEq)]
struct Episodes {
    season: Option<u32>,
    numbers: Vec<u32>,
    /// The number is only a bare one at the end of the name.
    trailing: bool,
}

/// `S01E05`, `s1.e5`, `S01E05E06`, `S01E05-E06`, `S01E05-06`, `S01E1015`.
static SEASON_EPISODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:^|[^a-z0-9])s(\d{1,2})[ ._-]?e(\d{1,4})((?:[ ._-]?-?[ ._-]?e\d{1,4})*)(?:-(\d{1,4})(?:[^a-z0-9]|$)|[^0-9]|$)",
    )
    .unwrap()
});
/// `1x05`.
static CROSS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(\d{1,2})x(\d{2,3})(?:[^0-9]|$)").unwrap());
/// `Season 1` or `S01`, on a folder or beside the episode (`Show S2 - 05`).
static SEASON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(?:season[ ._-]?|s)(\d{1,2})(?:[^0-9]|$)").unwrap()
});
/// `2nd Season`.
static NTH_SEASON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(\d{1,2})(?:st|nd|rd|th)[ ._-]season(?:[^a-z0-9]|$)").unwrap()
});
/// A folder of specials, which are season 0.
static SPECIALS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|/)specials?(?:/|$)").unwrap());
/// `Episode 5`, `Ep05`, `E05` without a season beside it.
static EPISODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(?:episode|ep|e)[ ._-]?(\d{1,4})(?:[^0-9]|$)").unwrap()
});
/// Absolute numbering: `Show - 05`, `Show - 105 [1080p]`.
static ABSOLUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\s)-\s(\d{1,4})(?:v\d)?(?:[\s.\[(]|$)").unwrap());
/// `Show 05 [1080p]`, `Show 05`.
static TRAILING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s(\d{1,4})(?:v\d)?\s*(?:[\[(]|$)").unwrap());
/// `05 - Title`, `05. Title`, `05`.
static LEADING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{1,4})(?:v\d)?(?:\s+-\s|\.\s|$)").unwrap());
/// `(OVA)`, `NCOP2`, `SP1`, or a word such as `Trailer` closing the name after its number or a
/// dash. Elsewhere those words belong to a title.
static EXTRA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)[\[(](?:ova|oad|sp|specials?|preview|ncop|nced|trailer|sample)[ ._-]?\d{0,3}(?:v\d)?[\])]",
        r"|(?:^|[^a-z0-9])(?:ova|oad|ncop|nced|sp\d{1,3})(?:v?\d{1,3})?(?:[^a-z0-9]|$)",
        r"|(?:^|\s-\s|\d(?:v\d)?[ ._-]+)(?:sp|specials?|preview|trailer|sample)",
        r"(?:[ ._-]?\d{1,3})?(?:\s*[\[(][^\])]*[\])])*$",
    ))
    .unwrap()
});
static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{1,4}").unwrap());

/// The season a folder or file name gives.
fn season_in(text: &str) -> Option<u32> {
    let found = NTH_SEASON
        .captures(text)
        .or_else(|| SEASON.captures(text))?;
    found[1].parse().ok()
}

impl Episodes {
    fn of(path: &str) -> Self {
        let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
        if let Some(found) = SEASON_EPISODE.captures(name) {
            let mut numbers = vec![found[2].parse().unwrap_or(0)];
            numbers.extend(
                NUMBER
                    .find_iter(&found[3])
                    .filter_map(|number| number.as_str().parse::<u32>().ok()),
            );
            // `S01E05-06`: a bare number ends a range only when it is close, unlike a year.
            if let Some(end) = found
                .get(4)
                .and_then(|end| end.as_str().parse::<u32>().ok())
                && let (Some(&first), Some(&last)) = (numbers.first(), numbers.last())
                && end > last
                && end - first < 10
            {
                numbers.push(end);
            }
            // `S01E05-E07` covers 6 too.
            if let (Some(&first), Some(&last)) = (numbers.first(), numbers.last())
                && last > first
                && last - first < 10
            {
                numbers = (first..=last).collect();
            }
            return Self {
                season: found[1].parse().ok(),
                numbers,
                trailing: false,
            };
        }
        if let Some(found) = CROSS.captures(name) {
            return Self {
                season: found[1].parse().ok(),
                numbers: vec![found[2].parse().unwrap_or(0)],
                trailing: false,
            };
        }
        let season = season_in(name)
            .or_else(|| SPECIALS.is_match(folders).then_some(0))
            .or_else(|| season_in(folders));
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        let number = |found: regex::Captures<'_>| found[1].parse::<u32>().ok();
        // Bare numbers are read last, and a year is not one.
        let bare = |pattern: &Regex| {
            let found = pattern.captures(stem).and_then(number);
            found.filter(|number| !(1900..2100).contains(number))
        };
        let marked = EPISODE
            .captures(name)
            .or_else(|| ABSOLUTE.captures(name))
            .and_then(number);
        let at_end = marked.is_none().then(|| bare(&TRAILING)).flatten();
        let episode = marked.or(at_end).or_else(|| bare(&LEADING));
        Self {
            season: season.filter(|_| episode.is_some()),
            numbers: episode.into_iter().collect(),
            trailing: at_end.is_some(),
        }
    }

    fn names_no_episode(&self) -> bool {
        self.numbers.is_empty() || self.trailing && self.season.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

    fn files(list: &[(&str, u64)]) -> Vec<(PathBuf, u64)> {
        list.iter()
            .map(|(path, size)| (PathBuf::from(path), *size))
            .collect()
    }

    fn source() -> TorrentSource {
        TorrentSource::from_stream(HASH, None, &[]).unwrap()
    }

    #[test]
    fn a_season_pack_plays_the_episode_not_the_largest_file() {
        let pack = files(&[
            ("Show.S01/Show.S01E01.1080p.mkv", 2_000),
            ("Show.S01/Show.S01E02.1080p.mkv", 1_500),
            ("Show.S01/Show.S01E03.1080p.mkv", 1_800),
            ("Show.S01/Show.S01E03.sample.mkv", 10),
        ]);
        assert_eq!(choose(&pack, &source().for_episode(1, 2)).unwrap(), 1);
        assert_eq!(choose(&pack, &source().for_episode(1, 3)).unwrap(), 2);
        // No episode asked for: the largest.
        assert_eq!(choose(&pack, &source()).unwrap(), 0);
    }

    #[test]
    fn a_pack_without_the_episode_is_an_error_and_never_another_episode() {
        let missing = |list: &[(&str, u64)], season, number| {
            matches!(
                choose(&files(list), &source().for_episode(season, number)),
                Err(TorrentError::EpisodeNotFound)
            )
        };
        let pack = [("Show.S01E01.mkv", 2_000), ("Show.S01E02.mkv", 1_500)];
        assert!(missing(&pack, 1, 9));
        assert!(missing(&pack, 2, 1));
        assert!(missing(&pack[..1], 1, 2));
        // A special is not the regular episode with its number.
        assert!(missing(&[("Show - 04.mkv", 9), ("Show - 05.mkv", 9)], 0, 5));
        assert!(missing(&[("Extras A.mkv", 9), ("Extras B.mkv", 9)], 1, 1));
        // The only video, named for nothing, is what the addon offered for this episode.
        let single = files(&[("the.pilot.mkv", 9), ("cover.jpg", 1)]);
        assert_eq!(choose(&single, &source().for_episode(1, 1)).unwrap(), 0);
    }

    #[test]
    fn a_whole_show_pack_counts_episodes_from_the_start() {
        let flat = files(&[
            ("[Group] Show - 01.mkv", 900),
            ("[Group] Show - 12.mkv", 100),
            ("[Group] Show - 13.mkv", 100),
        ]);
        let wanted = |season, number, absolute| {
            source()
                .for_episode(season, number)
                .with_absolute(Some(absolute), Some(12))
        };
        assert_eq!(choose(&flat, &wanted(2, 1, 13)).unwrap(), 2);
        assert_eq!(choose(&flat, &wanted(1, 1, 1)).unwrap(), 0);
        // Everything filed under season one.
        let one = files(&[("Show.S01E1014.mkv", 9), ("Show.S01E1015.mkv", 5)]);
        assert_eq!(choose(&one, &wanted(21, 124, 1015)).unwrap(), 1);
        // A file that names the season wins over the count.
        let named = files(&[("Show - 13.mkv", 900), ("Show S2 - 01.mkv", 100)]);
        assert_eq!(choose(&named, &wanted(2, 1, 13)).unwrap(), 1);
    }

    #[test]
    fn a_single_season_pack_is_numbered_from_its_own_start() {
        // Twelve episodes in the first season, thirteen in the second.
        let wanted = source().for_episode(2, 1).with_absolute(Some(13), Some(13));
        let numbered = |count: u32| {
            let names: Vec<String> = (1..=count)
                .map(|number| format!("Show II - {number:02}.mkv"))
                .collect();
            names
                .into_iter()
                .map(|name| (PathBuf::from(name), 100))
                .collect::<Vec<_>>()
        };
        assert_eq!(choose(&numbered(13), &wanted).unwrap(), 0);
        assert_eq!(choose(&numbered(36), &wanted).unwrap(), 12);
        // A file known only by the count from the start is still found.
        let one = files(&[("Show - 13.mkv", 9)]);
        assert_eq!(choose(&one, &wanted).unwrap(), 0);
    }

    #[test]
    fn an_extra_is_never_counted_as_an_episode() {
        let wanted = source().for_episode(2, 1).with_absolute(Some(13), Some(12));
        for extra in [
            "Show II - 13 (OVA).mkv",
            "Show II - OAD 13.mkv",
            "Show II - 13 [SP].mkv",
            "Show II - SP13.mkv",
            "Show II - 13 Special.mkv",
            "Show II - 13 - Preview.mkv",
            "Show II NCOP - 13.mkv",
            "Show II - 13 (Trailer).mkv",
            "Show II - 13 Sample.mkv",
        ] {
            let pack = files(&[("Show II - 01.mkv", 100), (extra, 900)]);
            assert_eq!(choose(&pack, &wanted).unwrap(), 0, "{extra}");
        }
        for title in [
            "Special Ops - 01 (BD).mkv",
            "Trailer Park Boys - 01.mkv",
            "Show - 01 - The Special.mkv",
            "Show - 01 (Uncensored).mkv",
        ] {
            assert!(!is_extra(title), "{title}");
        }
    }

    #[test]
    fn a_number_in_a_lone_films_title_is_no_episode() {
        let one = |name: &str| choose(&files(&[(name, 9)]), &source().for_episode(1, 1));
        assert_eq!(one("The 100 (2014) [1080p].mkv").unwrap(), 0);
        for named in [
            "S01E02.mkv",
            "Show 1x02.mkv",
            "Show Episode 2.mkv",
            "Show - 02.mkv",
        ] {
            assert!(
                matches!(one(named), Err(TorrentError::EpisodeNotFound)),
                "{named}"
            );
        }
    }

    #[test]
    fn specials_come_from_season_zero() {
        let pack = files(&[
            ("Show/Show.S01E05.mkv", 900),
            ("Show/Show.S00E05.mkv", 100),
            ("Show/Specials/06 - Making Of.mkv", 100),
        ]);
        assert_eq!(choose(&pack, &source().for_episode(0, 5)).unwrap(), 1);
        assert_eq!(choose(&pack, &source().for_episode(0, 6)).unwrap(), 2);
        assert_eq!(choose(&pack, &source().for_episode(1, 5)).unwrap(), 0);
    }

    #[test]
    fn file_idx_wins_and_must_name_a_real_file() {
        let pack = files(&[("a.mkv", 5), ("b.mkv", 9)]);
        let indexed = TorrentSource::from_stream(HASH, Some(0), &[]).unwrap();
        assert_eq!(choose(&pack, &indexed.for_episode(1, 2)).unwrap(), 0);
        let missing = TorrentSource::from_stream(HASH, Some(7), &[]).unwrap();
        assert!(choose(&pack, &missing).is_err());
    }

    #[test]
    fn file_must_include_comes_before_the_episode_and_accepts_javascript_syntax() {
        let pack = files(&[
            ("Film.2160p.mkv", 9_000),
            ("Film.1080p.mp4", 4_000),
            ("Extras/Making.Of.mp4", 5_000),
        ]);
        let hinted = |pattern: &str| source().with_file_must_include(&[pattern.to_owned()]);
        assert_eq!(choose(&pack, &hinted("/1080P\\.MP4$/i")).unwrap(), 1);
        assert_eq!(choose(&pack, &hinted("Making")).unwrap(), 2);
        // A malformed pattern is read as text, and no match falls through to the largest.
        assert_eq!(choose(&pack, &hinted("Film.1080p.mp4(")).unwrap(), 0);
        assert_eq!(choose(&pack, &hinted("nothing")).unwrap(), 0);
    }

    #[test]
    fn episode_names_are_read_in_their_common_shapes() {
        let read = |path: &str| Episodes::of(path);
        assert_eq!(
            read("Show.S02E05.mkv"),
            Episodes {
                season: Some(2),
                numbers: vec![5],
                ..Episodes::default()
            }
        );
        assert_eq!(
            read("show s2.e5 web.mkv"),
            Episodes {
                season: Some(2),
                numbers: vec![5],
                ..Episodes::default()
            }
        );
        assert_eq!(read("Show.S01E05E06.mkv").numbers, vec![5, 6]);
        assert_eq!(read("Show.S01E05-E07.mkv").numbers, vec![5, 6, 7]);
        assert_eq!(read("Show.S01E05-06.mkv").numbers, vec![5, 6]);
        assert_eq!(read("Show.S01E05-2024.mkv").numbers, vec![5]);
        assert_eq!(read("Show.S01E05-1080p.mkv").numbers, vec![5]);
        assert_eq!(
            read("Show.1x05.mkv"),
            Episodes {
                season: Some(1),
                numbers: vec![5],
                ..Episodes::default()
            }
        );
        assert_eq!(
            read("Show/Season 3/Episode 04.mkv"),
            Episodes {
                season: Some(3),
                numbers: vec![4],
                ..Episodes::default()
            }
        );
        assert_eq!(
            read("[Group] Show - 05 [1080p].mkv"),
            Episodes {
                season: None,
                numbers: vec![5],
                ..Episodes::default()
            }
        );
        let named = |season, number| Episodes {
            season,
            numbers: vec![number],
            ..Episodes::default()
        };
        assert_eq!(read("Show S0E5.mkv"), named(Some(0), 5));
        assert_eq!(read("Show.S01E1015.1080p.mkv"), named(Some(1), 1015));
        assert_eq!(read("Show S2 - 05.mkv"), named(Some(2), 5));
        assert_eq!(read("[Group] Show S2 - 05 [1080p].mkv"), named(Some(2), 5));
        assert_eq!(read("Show 2nd Season - 05.mkv"), named(Some(2), 5));
        assert_eq!(read("Show/05 - Title.mkv"), named(None, 5));
        assert_eq!(read("Show/Season 2/05 - Title.mkv"), named(Some(2), 5));
        assert_eq!(read("Show/05.mkv"), named(None, 5));
        let at_end = Episodes {
            trailing: true,
            ..named(None, 5)
        };
        assert_eq!(read("Show 05 [1080p].mkv"), at_end);
        assert_eq!(read("Show 05v2 (BD).mkv"), at_end);
        assert_eq!(read("24 - 05.mkv"), named(None, 5));
        // A resolution or year is not an episode.
        assert_eq!(read("Film 2019 [1080p].mkv"), Episodes::default());
        assert_eq!(read("2019 - Film.mkv"), Episodes::default());
        assert_eq!(read("Film 1080p.mkv"), Episodes::default());
        assert_eq!(read("Film.2019.1080p.x264.mkv"), Episodes::default());
        assert_eq!(read("Show.S01E05.1080p.x265.mkv").numbers, vec![5]);
    }

    #[test]
    fn absolute_numbering_is_used_only_when_no_file_names_a_season() {
        let pack = files(&[
            ("[Group] Show - 01 [1080p].mkv", 100),
            ("[Group] Show - 02 [1080p].mkv", 90),
        ]);
        assert_eq!(choose(&pack, &source().for_episode(1, 2)).unwrap(), 1);
    }

    #[test]
    fn only_video_files_are_candidates() {
        let pack = files(&[("cover.jpg", 99_999), ("subs.srt", 50), ("film.m2ts", 10)]);
        assert_eq!(choose(&pack, &source()).unwrap(), 2);
        assert!(matches!(
            choose(&files(&[("readme.txt", 5)]), &source()),
            Err(TorrentError::NoVideoFile)
        ));
    }
}
