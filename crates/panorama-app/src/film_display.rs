use crate::playback::{
    label_text::plain,
    traits::{self, Traits},
};
use panorama_core::{
    addons::{CoreSource, Episode, FailureKind, StreamGroup, StreamSource, StreamState},
    party::Problem,
};

/// Longest message shown from an addon.
const MESSAGE: usize = 200;

/// Film's adapted primary action without service or resume states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primary {
    /// Open account sign-in.
    SignIn,
    /// Await sources; the control is disabled.
    Loading,
    /// No source can play; the control asks the addons again.
    Unavailable,
    /// Start playback using the selected source.
    Play,
    /// Every episode out so far is watched; the control only says so.
    CaughtUp,
    /// None of a show's episodes is out yet.
    ComingSoon,
}
impl Primary {
    /// Resolve every adapted TSX primary-label row.
    pub fn at(signed_in: bool, loading: bool, playable: bool) -> Self {
        if !signed_in {
            Self::SignIn
        } else if !playable && loading {
            Self::Loading
        } else if !playable {
            Self::Unavailable
        } else {
            Self::Play
        }
    }
    /// Screen-reader and visible action copy.
    pub fn label(self) -> &'static str {
        match self {
            Self::SignIn => "Sign in to watch",
            Self::Loading => "Loading sources",
            Self::Unavailable => "Retry sources",
            Self::Play => "Play",
            Self::CaughtUp => "Caught up",
            Self::ComingSoon => "Coming soon",
        }
    }
    /// Whether activating this state can perform an action.
    pub fn enabled(self) -> bool {
        matches!(self, Self::SignIn | Self::Unavailable | Self::Play)
    }
}

/// Why nothing can play: what went wrong, and the addon it went wrong at when one did.
/// A failure outranks an addon that simply had nothing.
pub fn sources_trouble(groups: &[StreamGroup], failed: bool) -> Option<(Problem, Option<String>)> {
    let failure = groups.iter().find_map(|group| match &group.state {
        StreamState::Failed(kind) => Some((group.name.clone(), *kind)),
        _ => None,
    });
    if let Some((name, kind)) = failure {
        let problem = match kind {
            FailureKind::Offline => Problem::Unreachable,
            FailureKind::Timeout => Problem::Slow,
            _ => Problem::AddonError,
        };
        return Some((problem, Some(name)));
    }
    if failed && groups.is_empty() {
        return Some((Problem::Unreachable, None));
    }
    match groups {
        [] => None,
        [only] => Some((Problem::NoSources, Some(only.name.clone()))),
        _ => Some((Problem::NoSources, None)),
    }
}

/// The sentence for a source problem, naming the addon where it's known, so a friend
/// elsewhere can read out what their screen says. `episode` when it is about one of a show's.
pub fn trouble_text(problem: Problem, addon: Option<&str>, episode: bool) -> String {
    let this = if episode { "this episode" } else { "this film" };
    match (problem, addon) {
        (Problem::Unreachable, Some(name)) => {
            format!("Couldn't connect to {name}. This network may be blocking it.")
        }
        (Problem::Unreachable, None) => {
            "Couldn't reach your addons. Check the internet connection.".to_owned()
        }
        (Problem::Slow, Some(name)) => format!("{name} took too long to answer."),
        (Problem::Slow, None) => "Your addons took too long to answer.".to_owned(),
        (Problem::AddonError, Some(name)) => format!("{name} answered with an error."),
        (Problem::AddonError, None) => "Your addons answered with an error.".to_owned(),
        (Problem::NoSources, Some(name)) => format!("{name} has no sources for {this}."),
        (Problem::NoSources, None) => format!("None of your addons has a source for {this}."),
        (Problem::WontPlay, _) => format!("Your copy of {this} won't play."),
        (Problem::SignedOut, _) => "Sign in to watch.".to_owned(),
        (Problem::NoAddons, _) if episode => "None of your addons stream shows.".to_owned(),
        (Problem::NoAddons, _) => "None of your addons stream films.".to_owned(),
        (Problem::FilmNotFound, _) => format!("Couldn't find {this} in your addons."),
        (Problem::NoDirect, _) => "Couldn't connect straight to the host's computer.".to_owned(),
    }
}

/// What an addon that answered with nothing to play says instead. AIOStreams and others report
/// a bad key or a mistake in their setup as a row that opens a web page. `true` when the row
/// marks itself as an error; one that doesn't may only be a link, as to a streaming service.
pub fn addon_message(group: &StreamGroup) -> Option<(bool, String)> {
    let StreamState::Ready(streams) = &group.state else {
        return None;
    };
    if (streams.iter()).any(|source| crate::playback::source::resolve(source).is_ok()) {
        return None;
    }
    let external =
        |source: &&StreamSource| matches!(source.stream.source, CoreSource::External { .. });
    let marked = |source: &&StreamSource| {
        (source.name.as_deref()).is_some_and(|name| name.contains(['❌', '✖', '⛔', '🚫']))
    };
    // Rows of statistics can come before the error.
    let error = streams.iter().filter(external).find(marked);
    let row = error.or_else(|| streams.iter().find(external))?;
    let name = plain(row.name.as_deref().unwrap_or_default(), MESSAGE);
    let reason = (row.description.as_deref().or(row.title.as_deref())).unwrap_or_default();
    let reason = plain(reason, usize::MAX);
    let known = name.is_empty() || plain(&group.name, MESSAGE).eq_ignore_ascii_case(&name);
    let text = match (known, reason.is_empty()) {
        (true, true) => return None,
        (true, false) => reason,
        (false, true) => name,
        (false, false) => format!("{name}: {reason}"),
    };
    let mut shown = plain(&text, MESSAGE);
    if shown.chars().count() < text.chars().count() {
        shown = format!("{}…", shown.trim_end());
    } else if shown.ends_with(char::is_alphanumeric) {
        shown.push('.');
    }
    Some((error.is_some(), shown))
}

/// [`sources_trouble`] as the film page says it, or the addon's own words: an error it reports
/// comes before everything, since the user can act on it, and another message before "no
/// sources".
pub fn sources_problem(groups: &[StreamGroup], failed: bool, episode: bool) -> Option<String> {
    let said = |error: bool| {
        groups.iter().find_map(|group| {
            let (marked, text) = addon_message(group)?;
            (marked || !error).then(|| format!("{}: {text}", plain(&group.name, 80)))
        })
    };
    if let Some(text) = said(true) {
        return Some(text);
    }
    let (problem, addon) = sources_trouble(groups, failed)?;
    if problem == Problem::NoSources
        && let Some(text) = said(false)
    {
        return Some(text);
    }
    Some(trouble_text(problem, addon.as_deref(), episode))
}

/// What to say when the user's own filters leave none of the sources found.
pub fn all_hidden(episode: bool) -> String {
    let this = if episode { "episode" } else { "film" };
    format!("Your source settings hide every source for this {this}.")
}

/// An episode's number wherever one is shown: "S1, E3".
pub fn episode_code(season: u32, number: u32) -> String {
    format!("S{season}, E{number}")
}

/// Optional video and audio badges extracted from a playable source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Quality {
    /// Resolution label, if recognized.
    pub video: Option<&'static str>,
    /// Dolby Vision, HDR10+ or HDR.
    pub range: Option<&'static str>,
    /// The best sound format it names, if better than ordinary surround.
    pub sound: Option<&'static str>,
    /// `7.1` or `5.1`.
    pub channels: Option<&'static str>,
}
impl Quality {
    /// What the badges say: picture then sound, and Dolby's formats, which have no edge, last.
    fn labels(self) -> impl Iterator<Item = &'static str> {
        let all = [self.video, self.range, self.sound, self.channels];
        let dolby = |label: &&str| label.starts_with("Dolby");
        let (last, rest): (Vec<_>, Vec<_>) = all.into_iter().flatten().partition(dolby);
        rest.into_iter().chain(last)
    }
    /// The badges on the film page.
    pub fn badges(self) -> impl Iterator<Item = gpui::Div> {
        self.labels().map(crate::ui::badge::format)
    }
    /// Parse bounded addon display names, titles and behavior-hint values.
    pub fn parse(text: &str) -> Self {
        let upper = text.to_uppercase();
        let traits = Traits::parse(text);
        Self {
            video: match traits.height {
                Some(2160..) => Some("4K"),
                Some(720..) => Some("HD"),
                _ => None,
            },
            range: traits.range.and_then(|range| range.badge()),
            sound: (traits.atmos.then_some("Dolby Atmos")).or_else(|| sound(&upper)),
            channels: if names_channels(&upper, "7.1") || upper.contains("8CH") {
                Some("7.1")
            } else {
                (names_channels(&upper, "5.1") || upper.contains("6CH")).then_some("5.1")
            },
        }
    }
    /// Inspect names, titles, filenames and additional display hints without logging them.
    pub fn from_source(source: &StreamSource) -> Self {
        Self::parse(&traits::printed(source))
    }
}

/// The best sound format `upper` names short of Dolby Atmos. A file often holds several, the lesser as fallbacks.
fn sound(upper: &str) -> Option<&'static str> {
    let words: Vec<&str> = upper
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let has = |name: &[&str]| words.windows(name.len()).any(|found| found == name);
    // Channel counts run on from a name: "TRUEHD7".
    let truehd = words.iter().any(|word| word.starts_with("TRUEHD"));
    if has(&["DTS", "X"]) || has(&["DTSX"]) {
        Some("DTS:X")
    } else if truehd {
        Some("Dolby TrueHD")
    } else if has(&["DTS", "HD"]) || has(&["DTSHD"]) {
        Some("DTS-HD")
    } else {
        None
    }
}

/// Whether `upper` names sound in `channels`, rather than a size or a longer number: "5.1 GB",
/// "15.1".
fn names_channels(upper: &str, channels: &str) -> bool {
    upper.match_indices(channels).any(|(at, found)| {
        let digit = |c: char| c.is_ascii_digit();
        let after = &upper[at + found.len()..];
        let unit = after.trim_start();
        !upper[..at].ends_with(digit)
            && !after.starts_with(digit)
            && !["KB", "MB", "GB", "TB", "MIB", "GIB", "TIB"]
                .iter()
                .any(|size| unit.starts_with(size))
    })
}

/// Streams of ready groups, in account order, whose target is a URL or torrent info hash.
pub fn playable(groups: &[StreamGroup]) -> impl Iterator<Item = &StreamSource> {
    groups
        .iter()
        .filter_map(|group| match &group.state {
            StreamState::Ready(sources) => Some(sources),
            _ => None,
        })
        .flatten()
        .filter(|source| {
            serde_json::to_value(&source.stream).is_ok_and(|value| {
                value.get("url").is_some_and(|url| url.is_string())
                    || value.get("infoHash").is_some()
            })
        })
}

/// First stream of the first ready group whose target is a URL or torrent info hash.
pub fn first_playable(groups: &[StreamGroup]) -> Option<StreamSource> {
    playable(groups).next().cloned()
}

/// A positive score is visible when votes are positive or absent from addon metadata.
pub fn rating(score: Option<&str>, votes: Option<u64>) -> Option<String> {
    let score = score?.parse::<f64>().ok()?;
    (score.is_finite() && score > 0.0 && votes != Some(0)).then(|| format!("{score:.1}"))
}

/// The minutes in an addon's runtime ("173 min", "2h53min", "PT2H53M").
fn minutes(text: &str) -> Option<u32> {
    let lower = text.to_ascii_lowercase();
    let numbers: Vec<u32> = lower
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|n| n.parse().ok())
        .collect();
    match (lower.contains('h'), numbers.as_slice()) {
        (true, [hours]) => hours.checked_mul(60),
        (true, [hours, minutes]) => hours.checked_mul(60)?.checked_add(*minutes),
        (false, [minutes]) => Some(*minutes),
        _ => None,
    }
}

/// How long `video_id` plays, in seconds: the episode's own length, or the title's.
pub fn seconds(runtime: Option<&str>, episodes: &[Episode], video_id: &str) -> Option<f64> {
    let episode = episodes.iter().find(|episode| episode.id == video_id);
    episode
        .and_then(|episode| episode.runtime)
        .or_else(|| minutes(runtime?))
        .filter(|minutes| *minutes > 0)
        .map(|minutes| f64::from(minutes) * 60.0)
}

/// An addon's runtime as "2h 53m"; "45 min" becomes "45m". Shapes it cannot read pass through
/// untouched.
pub fn runtime(text: &str) -> String {
    let Some(minutes) = minutes(text) else {
        return text.to_string();
    };
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn runtimes_read_as_hours_and_minutes() {
        for (text, shown) in [
            ("173 min", "2h 53m"),
            ("2h53min", "2h 53m"),
            ("2h 53m", "2h 53m"),
            ("PT2H53M", "2h 53m"),
            ("1 hr 30 min", "1h 30m"),
            ("45 min", "45m"),
            ("120 min", "2h"),
            ("2h", "2h"),
            ("2:53", "2:53"),
            ("", ""),
        ] {
            assert_eq!(runtime(text), shown, "{text}");
        }
    }
    #[test]
    fn every_primary_label_row() {
        for loading in [false, true] {
            for playable in [false, true] {
                assert_eq!(Primary::at(false, loading, playable), Primary::SignIn);
            }
        }
        for (loading, playable, state, label, enabled) in [
            (true, false, Primary::Loading, "Loading sources", false),
            (false, false, Primary::Unavailable, "Retry sources", true),
            (false, true, Primary::Play, "Play", true),
            (true, true, Primary::Play, "Play", true),
        ] {
            let actual = Primary::at(true, loading, playable);
            assert_eq!(actual, state);
            assert_eq!(actual.label(), label);
            assert_eq!(actual.enabled(), enabled);
        }
        assert_eq!(Primary::SignIn.label(), "Sign in to watch");
        assert!(Primary::SignIn.enabled());
    }
    #[test]
    fn the_problem_names_the_addon_that_failed() {
        let group = |name: &str, state| StreamGroup {
            addon: serde_json::from_value("a#0".into()).expect("key"),
            name: name.to_owned(),
            embedded: false,
            state,
        };
        let empty = group("Cinemeta Streams", StreamState::Empty);
        let blocked = group("AIOStreams", StreamState::Failed(FailureKind::Offline));
        let slow = group("AIOStreams", StreamState::Failed(FailureKind::Timeout));
        assert_eq!(
            sources_problem(&[empty.clone(), blocked], false, false).as_deref(),
            Some("Couldn't connect to AIOStreams. This network may be blocking it.")
        );
        assert_eq!(
            sources_problem(&[slow], false, false).as_deref(),
            Some("AIOStreams took too long to answer.")
        );
        assert_eq!(
            sources_problem(std::slice::from_ref(&empty), false, false).as_deref(),
            Some("Cinemeta Streams has no sources for this film.")
        );
        assert_eq!(
            sources_problem(std::slice::from_ref(&empty), false, true).as_deref(),
            Some("Cinemeta Streams has no sources for this episode.")
        );
        assert_eq!(
            sources_problem(&[], true, false).as_deref(),
            Some("Couldn't reach your addons. Check the internet connection.")
        );
        assert_eq!(sources_problem(&[], false, false), None);
    }
    fn reporting(name: &str, rows: serde_json::Value) -> StreamGroup {
        let rows = rows.as_array().expect("rows").iter().map(|row| {
            let text = |field: &str| row[field].as_str().map(str::to_owned);
            StreamSource {
                stream: serde_json::from_value(row.clone()).expect("stream"),
                name: text("name"),
                title: text("description"),
                description: text("description"),
            }
        });
        StreamGroup {
            addon: serde_json::from_value("aio#0".into()).expect("key"),
            name: name.to_owned(),
            embedded: false,
            state: StreamState::Ready(rows.collect()),
        }
    }
    #[test]
    fn an_addon_that_reports_a_problem_is_quoted() {
        let page = "https://github.com/Viren070/AIOStreams";
        let error = serde_json::json!({
            "name": "[❌] AIOStreams", "externalUrl": page,
            "description": "Invalid\u{202E} TorBox\nAPI key",
        });
        let stats = serde_json::json!({
            "name": "📊 Statistics", "externalUrl": page, "description": "0 of 12 kept",
        });
        let inner = serde_json::json!({
            "name": "[❌] Torrentio", "externalUrl": page, "description": "Request timed out.",
        });
        let blocked = StreamGroup {
            name: "Torrentio".into(),
            state: StreamState::Failed(FailureKind::Offline),
            ..reporting("", serde_json::json!([]))
        };
        let says = |rows: serde_json::Value| {
            sources_problem(
                &[blocked.clone(), reporting("AIOStreams", rows)],
                false,
                false,
            )
        };
        // The error the addon marks comes before its statistics and before another's failure.
        assert_eq!(
            says(serde_json::json!([stats, error])).as_deref(),
            Some("AIOStreams: Invalid TorBox API key.")
        );
        assert_eq!(
            says(serde_json::json!([inner])).as_deref(),
            Some("AIOStreams: Torrentio: Request timed out.")
        );
        // A row that isn't marked explains an empty answer, but not another addon's failure.
        assert_eq!(
            says(serde_json::json!([stats])).as_deref(),
            Some("Couldn't connect to Torrentio. This network may be blocking it.")
        );
        let alone = reporting("AIOStreams", serde_json::json!([stats]));
        assert_eq!(
            sources_problem(std::slice::from_ref(&alone), false, false).as_deref(),
            Some("AIOStreams: Statistics: 0 of 12 kept.")
        );
        // With something to play, the row is only a link.
        let playable = serde_json::json!({"name": "1080p", "url": "https://x.invalid/a.mkv"});
        let mixed = reporting("AIOStreams", serde_json::json!([error, playable]));
        assert_eq!(addon_message(&mixed), None);
        let long = "word ".repeat(400);
        let wordy = serde_json::json!({
            "name": "[❌] AIOStreams", "externalUrl": page, "description": long,
        });
        let text = addon_message(&reporting("AIOStreams", serde_json::json!([wordy])));
        let (marked, text) = text.expect("message");
        assert!(marked);
        assert!(text.ends_with("word…") && text.chars().count() <= MESSAGE + 1);
    }
    #[test]
    fn quality_names() {
        for text in ["2160p", "4K", "1080p 2160p", "UHD"] {
            assert_eq!(Quality::parse(text).video, Some("4K"));
        }
        for text in ["1080p", "720p", "HD", "FHD", "1080p UHD BluRay"] {
            assert_eq!(Quality::parse(text).video, Some("HD"));
        }
        for text in ["5.1", "DD5.1", "DDP5.1", "6CH", "ddp5.1"] {
            assert_eq!(Quality::parse(text).channels, Some("5.1"));
        }
        assert_eq!(Quality::parse("480p stereo"), Quality::default());
        for text in ["AAC 2.0 5.1 GB", "💾 15.1 GB", "5.1gib", "5.15 Mbps"] {
            assert_eq!(Quality::parse(text).channels, None, "{text}");
        }
        for text in ["5.1 GB DDP5.1", "AAC.5.1", "DTS 5.1.2", "TrueHD 5.1 24 GB"] {
            assert_eq!(Quality::parse(text).channels, Some("5.1"), "{text}");
        }
        let labels = |text| Quality::parse(text).labels().collect::<Vec<_>>();
        assert_eq!(
            labels("2160p DV TrueHD Atmos 7.1"),
            ["4K", "7.1", "Dolby Vision", "Dolby Atmos"]
        );
        assert_eq!(labels("2160p HDR Atmos"), ["4K", "HDR", "Dolby Atmos"]);
        for (text, range, sound, channels) in [
            (
                "2160p.BluRay.REMUX.DV.HDR10.TrueHD.7.1.Atmos",
                Some("Dolby Vision"),
                Some("Dolby Atmos"),
                Some("7.1"),
            ),
            (
                "2160p HDR10+ DTS-HD MA 5.1",
                Some("HDR10+"),
                Some("DTS-HD"),
                Some("5.1"),
            ),
            (
                "2160p HDR DTS:X 7.1",
                Some("HDR"),
                Some("DTS:X"),
                Some("7.1"),
            ),
            ("1080p DTS x264", None, None, None),
            (
                "1080p TrueHD7.1 7.1 GB",
                None,
                Some("Dolby TrueHD"),
                Some("7.1"),
            ),
            ("1080p SDR AAC 7.1 GB", None, None, None),
        ] {
            let quality = Quality::parse(text);
            assert_eq!(
                (quality.range, quality.sound, quality.channels),
                (range, sound, channels),
                "{text}"
            );
        }
    }
    #[test]
    fn rating_visibility() {
        for score in [
            None,
            Some("0"),
            Some("-1"),
            Some("NaN"),
            Some("inf"),
            Some("unknown"),
        ] {
            assert!(rating(score, None).is_none());
        }
        assert_eq!(rating(Some("7.6"), None), Some("7.6".into()));
        assert!(rating(Some("7.6"), Some(0)).is_none());
        assert_eq!(rating(Some("7.6"), Some(2485)), Some("7.6".into()));
    }
}

pub fn format_time_left(offset: f64, duration: Option<f64>) -> Option<String> {
    let duration = duration.filter(|value| value.is_finite() && *value > 0.0)?;
    if !offset.is_finite() {
        return None;
    }
    let minutes = ((duration - offset).max(0.0) / 60.0).round().max(1.0) as u64;
    let hours = minutes / 60;
    Some(if hours > 0 {
        format!("{hours}h {}m", minutes % 60)
    } else {
        format!("{minutes}m")
    })
}

#[cfg(test)]
mod time_left_tests {
    #[test]
    fn time_left_rounding_and_bounds() {
        for (offset, duration, expected) in [
            (0.0, None, None),
            (0.0, Some(0.0), None),
            (0.0, Some(-1.0), None),
            (0.0, Some(89.0), Some("1m")),
            (0.0, Some(90.0), Some("2m")),
            (0.0, Some(3600.0), Some("1h 0m")),
            (1200.0, Some(6100.0), Some("1h 22m")),
            (100.0, Some(20.0), Some("1m")),
        ] {
            assert_eq!(
                super::format_time_left(offset, duration).as_deref(),
                expected
            );
        }
        assert!(super::format_time_left(f64::NAN, Some(60.0)).is_none());
        assert!(super::format_time_left(0.0, Some(f64::INFINITY)).is_none());
    }
}
