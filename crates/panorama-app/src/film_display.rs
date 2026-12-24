use panorama_core::{
    addons::{Episode, FailureKind, StreamGroup, StreamSource, StreamState},
    party::Problem,
};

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
/// elsewhere can read out what their screen says.
pub fn trouble_text(problem: Problem, addon: Option<&str>) -> String {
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
        (Problem::NoSources, Some(name)) => format!("{name} has no sources for this film."),
        (Problem::NoSources, None) => "None of your addons has a source for this film.".to_owned(),
        (Problem::WontPlay, _) => "Your copy of this film won't play.".to_owned(),
        (Problem::SignedOut, _) => "Sign in to watch.".to_owned(),
        (Problem::NoAddons, _) => "None of your addons stream films.".to_owned(),
        (Problem::FilmNotFound, _) => "Couldn't find this film in your addons.".to_owned(),
        (Problem::NoDirect, _) => "Couldn't connect straight to the host's computer.".to_owned(),
    }
}

/// [`sources_trouble`] as the film page says it.
pub fn sources_problem(groups: &[StreamGroup], failed: bool) -> Option<String> {
    let (problem, addon) = sources_trouble(groups, failed)?;
    Some(trouble_text(problem, addon.as_deref()))
}

/// Optional video and audio badges extracted from a playable source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Quality {
    /// Resolution label, if recognized.
    pub video: Option<&'static str>,
    /// Whether the source advertises six-channel audio.
    pub surround: bool,
}
impl Quality {
    /// The badges, `4K` then `5.1`, as the film page and the hover ticket draw them.
    pub fn badges(self) -> impl Iterator<Item = gpui::Div> {
        self.video
            .into_iter()
            .chain(self.surround.then_some("5.1"))
            .map(crate::ui::badge::badge)
    }
    /// Parse bounded addon display names, titles and behavior-hint values.
    pub fn parse(text: &str) -> Self {
        let text = text.to_uppercase();
        Self {
            video: if text.contains("2160P") || text.contains("4K") {
                Some("4K")
            } else if text.contains("1080P")
                || text.contains("720P")
                || text
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|s| s == "HD")
            {
                Some("HD")
            } else {
                None
            },
            surround: text.contains("5.1") || text.contains("6CH"),
        }
    }
    /// Inspect names, titles, filenames and additional display hints without logging them.
    pub fn from_source(source: &StreamSource) -> Self {
        let hints = &source.stream.behavior_hints;
        let text = [
            source.name.as_deref(),
            source.title.as_deref(),
            source.description.as_deref(),
            hints.filename.as_deref(),
            hints.binge_group.as_deref(),
        ]
        .into_iter()
        .flatten()
        .chain(hints.other.values().filter_map(|value| value.as_str()))
        .map(|text| text.chars().take(1000).collect::<String>())
        .collect::<Vec<_>>()
        .join(" ");
        Self::parse(&text)
    }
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
            state,
        };
        let empty = group("Cinemeta Streams", StreamState::Empty);
        let blocked = group("AIOStreams", StreamState::Failed(FailureKind::Offline));
        let slow = group("AIOStreams", StreamState::Failed(FailureKind::Timeout));
        assert_eq!(
            sources_problem(&[empty.clone(), blocked], false).as_deref(),
            Some("Couldn't connect to AIOStreams. This network may be blocking it.")
        );
        assert_eq!(
            sources_problem(&[slow], false).as_deref(),
            Some("AIOStreams took too long to answer.")
        );
        assert_eq!(
            sources_problem(std::slice::from_ref(&empty), false).as_deref(),
            Some("Cinemeta Streams has no sources for this film.")
        );
        assert_eq!(
            sources_problem(&[], true).as_deref(),
            Some("Couldn't reach your addons. Check the internet connection.")
        );
        assert_eq!(sources_problem(&[], false), None);
    }
    #[test]
    fn quality_names() {
        for text in ["2160p", "4K", "1080p 2160p"] {
            assert_eq!(Quality::parse(text).video, Some("4K"));
        }
        for text in ["1080p", "720p", "HD"] {
            assert_eq!(Quality::parse(text).video, Some("HD"));
        }
        for text in ["5.1", "DD5.1", "DDP5.1", "6CH", "ddp5.1"] {
            assert!(Quality::parse(text).surround);
        }
        assert_eq!(Quality::parse("480p stereo"), Quality::default());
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
