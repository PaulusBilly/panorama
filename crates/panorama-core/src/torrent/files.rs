//! Which file of a torrent to play.

use super::{TorrentError, TorrentSource};
use regex::{Regex, RegexBuilder};
use std::{path::Path, sync::LazyLock};

const VIDEO_EXTENSIONS: &[&str] = &[
    "mkv", "mp4", "avi", "mov", "webm", "m4v", "ts", "m2ts", "mpg", "mpeg", "wmv",
];

/// The addon's `fileIdx` when it names a file; otherwise, among the video files, the largest
/// one matching the addon's `fileMustInclude`, then the largest one named for the episode
/// being played, then the largest video, as Stremio's streaming server chooses.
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
        if let Some(index) = largest(&|path| {
            let found = Episodes::of(path);
            found.season == Some(season) && found.numbers.contains(&number)
        }) {
            return Ok(index);
        }
        // Absolute numbering ("Show - 05.mkv") names no season at all.
        if let Some(index) = largest(&|path| {
            let found = Episodes::of(path);
            found.season.is_none() && found.numbers.contains(&number)
        }) {
            return Ok(index);
        }
    }
    largest(&|_| true).ok_or(TorrentError::NoVideoFile)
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
}

/// `S01E05`, `s1.e5`, `S01E05E06`, `S01E05-E06`.
static SEASON_EPISODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])s(\d{1,2})[ ._-]?e(\d{1,3})((?:[ ._-]?-?[ ._-]?e\d{1,3})*)")
        .unwrap()
});
/// `1x05`.
static CROSS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(\d{1,2})x(\d{2,3})(?:[^0-9]|$)").unwrap());
/// `Season 1` or `S01` on a folder.
static SEASON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(?:season[ ._-]?|s)(\d{1,2})(?:[^0-9]|$)").unwrap()
});
/// `Episode 5`, `Ep05`, `E05` without a season beside it.
static EPISODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(?:episode|ep|e)[ ._-]?(\d{1,3})(?:[^0-9]|$)").unwrap()
});
/// Absolute numbering: `Show - 05`, `Show - 105 [1080p]`.
static ABSOLUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\s)-\s(\d{1,4})(?:v\d)?(?:[\s.\[(]|$)").unwrap());
static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{1,3}").unwrap());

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
            };
        }
        if let Some(found) = CROSS.captures(name) {
            return Self {
                season: found[1].parse().ok(),
                numbers: vec![found[2].parse().unwrap_or(0)],
            };
        }
        let season = SEASON
            .captures(folders)
            .and_then(|found| found[1].parse().ok());
        let episode = EPISODE
            .captures(name)
            .or_else(|| ABSOLUTE.captures(name))
            .and_then(|found| found[1].parse().ok());
        Self {
            season: season.filter(|_| episode.is_some()),
            numbers: episode.into_iter().collect(),
        }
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
        // No episode known, or none named: the largest, as before.
        assert_eq!(choose(&pack, &source()).unwrap(), 0);
        assert_eq!(choose(&pack, &source().for_episode(1, 9)).unwrap(), 0);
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
                numbers: vec![5]
            }
        );
        assert_eq!(
            read("show s2.e5 web.mkv"),
            Episodes {
                season: Some(2),
                numbers: vec![5]
            }
        );
        assert_eq!(read("Show.S01E05E06.mkv").numbers, vec![5, 6]);
        assert_eq!(read("Show.S01E05-E07.mkv").numbers, vec![5, 6, 7]);
        assert_eq!(
            read("Show.1x05.mkv"),
            Episodes {
                season: Some(1),
                numbers: vec![5]
            }
        );
        assert_eq!(
            read("Show/Season 3/Episode 04.mkv"),
            Episodes {
                season: Some(3),
                numbers: vec![4]
            }
        );
        assert_eq!(
            read("[Group] Show - 05 [1080p].mkv"),
            Episodes {
                season: None,
                numbers: vec![5]
            }
        );
        // A resolution or year is not an episode.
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
