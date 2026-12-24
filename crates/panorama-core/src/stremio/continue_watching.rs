use stremio_core::types::library::LibraryItem;

use crate::addons::Kind;

use super::{
    CoreSession, FilmMeta, ResumePoint, Standing,
    progress::{pointer, resume_point},
};

const PLAYING: usize = 20;
/// Shows between episodes, with room for those the row drops for being caught up.
const BETWEEN: usize = 40;

#[derive(Clone, Debug, PartialEq)]
pub struct ContinueItem {
    pub film: FilmMeta,
    /// Where to resume; past the resume rule while `standing` is [`Standing::InProgress`], else
    /// at the start of an episode.
    pub resume: ResumePoint,
    /// For a show between episodes, whether `resume` names the next one or the one just ended.
    pub standing: Standing,
}

impl ContinueItem {
    pub fn progress(&self) -> f32 {
        self.resume.progress()
    }
}

/// What `item` offers to continue. A film needs a position worth resuming; a show also stays
/// while it points at an episode still to come.
fn standing(item: &LibraryItem) -> Option<(ResumePoint, Standing)> {
    if let Some(resume) = resume_point(&item.state) {
        return Some((resume, Standing::InProgress));
    }
    let pointer = pointer(&item.state)?;
    let between = matches!(pointer.standing, Standing::Next | Standing::Ended)
        && Kind::parse(&item.r#type) != Some(Kind::Movie)
        // A title that plays by its own id has no next episode.
        && pointer.video_id != item.id;
    between.then(|| {
        let resume = ResumePoint {
            offset_secs: 0.0,
            duration_secs: item.state.duration as f64 / 1000.0,
            video_id: Some(pointer.video_id),
        };
        (resume, pointer.standing)
    })
}

impl CoreSession {
    /// Films worth resuming and shows with an episode to go on with, last watched first: at most
    /// 20 part way and 40 between episodes, which the row narrows once it knows what has aired.
    /// Empty while signed out. Reads the rehydrated library, so it works offline.
    pub fn continue_watching(&self) -> Vec<ContinueItem> {
        let Some(running) = self.running().filter(|_| self.is_signed_in()) else {
            return Vec::new();
        };
        let model = running.runtime.model().unwrap_or_else(|p| p.into_inner());
        select(model.ctx.inner.library.items.values())
    }
}

// Mirrors the core's `is_in_continue_watching`: a removed item that is still
// temporary shows up, so films played but never saved appear.
pub(super) fn select<'a>(items: impl IntoIterator<Item = &'a LibraryItem>) -> Vec<ContinueItem> {
    let mut found: Vec<_> = items
        .into_iter()
        .filter(|item| Kind::parse(&item.r#type).is_some() && (!item.removed || item.temp))
        .filter_map(|item| Some((item, standing(item)?)))
        .collect();
    let seen = |item: &LibraryItem| item.state.last_watched.unwrap_or(item.mtime);
    found.sort_by(|(a, _), (b, _)| seen(b).cmp(&seen(a)).then_with(|| a.id.cmp(&b.id)));
    let (mut playing, mut between) = (0, 0);
    found
        .into_iter()
        .filter(|(_, (_, standing))| {
            let (count, limit) = match standing {
                Standing::InProgress => (&mut playing, PLAYING),
                _ => (&mut between, BETWEEN),
            };
            *count += 1;
            *count <= limit
        })
        .filter_map(|(item, (resume, standing))| {
            Some(ContinueItem {
                film: FilmMeta {
                    id: item.id.clone(),
                    kind: Kind::parse(&item.r#type)?,
                    name: item.name.clone(),
                    poster: item.poster.clone(),
                },
                resume,
                standing,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    struct Case<'a> {
        id: &'a str,
        kind: &'a str,
        removed: bool,
        temp: bool,
        offset_secs: u64,
        duration_secs: u64,
        last_watched: Option<&'a str>,
        mtime: &'a str,
    }

    const T1: &str = "2024-01-01T00:00:00Z";
    const T2: &str = "2024-02-01T00:00:00Z";
    const T3: &str = "2024-03-01T00:00:00Z";

    fn case(id: &str) -> Case<'_> {
        Case {
            id,
            kind: "movie",
            removed: false,
            temp: false,
            offset_secs: 600,
            duration_secs: 7200,
            last_watched: Some(T1),
            mtime: T1,
        }
    }

    fn ids(cases: &[Case]) -> Vec<String> {
        let library: Vec<LibraryItem> = cases
            .iter()
            .map(|c| {
                serde_json::from_value(json!({
                    "_id": c.id, "name": c.id, "type": c.kind,
                    "removed": c.removed, "temp": c.temp, "_mtime": c.mtime,
                    "state": {
                        "lastWatched": c.last_watched,
                        "timeWatched": 0,
                        "timeOffset": c.offset_secs * 1000,
                        "overallTimeWatched": 0,
                        "timesWatched": 0,
                        "flaggedWatched": 0,
                        "duration": c.duration_secs * 1000,
                    },
                }))
                .unwrap()
            })
            .collect();
        select(&library).into_iter().map(|c| c.film.id).collect()
    }

    #[test]
    fn selects_only_known_kinds_that_are_visible() {
        let cases = [
            Case {
                kind: "series",
                ..case("series")
            },
            Case {
                kind: "anime",
                ..case("anime")
            },
            Case {
                kind: "tv",
                ..case("live")
            },
            Case {
                removed: true,
                ..case("removed")
            },
            Case {
                removed: true,
                temp: true,
                ..case("removed-temp")
            },
            Case {
                temp: true,
                ..case("temp")
            },
            case("saved"),
        ];
        assert_eq!(
            ids(&cases),
            ["anime", "removed-temp", "saved", "series", "temp"]
        );
    }

    #[test]
    fn applies_the_resume_boundaries() {
        let cases = [
            Case {
                offset_secs: 29,
                ..case("offset-29")
            },
            Case {
                offset_secs: 30,
                ..case("offset-30")
            },
            Case {
                offset_secs: 100,
                duration_secs: 159,
                ..case("left-59")
            },
            Case {
                offset_secs: 100,
                duration_secs: 160,
                ..case("left-60")
            },
        ];
        assert_eq!(ids(&cases), ["left-60", "offset-30"]);
    }

    #[test]
    fn a_show_between_episodes_stays_with_the_one_it_points_at() {
        let show = |kind: &str, video: &str, offset_ms: u64, duration_ms: u64| -> LibraryItem {
            serde_json::from_value(json!({
                "_id": "s", "name": "Show", "type": kind, "removed": false, "temp": false,
                "_mtime": T1, "state": {
                    "video_id": video, "timeWatched": 0, "timeOffset": offset_ms,
                    "overallTimeWatched": 0, "timesWatched": 0, "flaggedWatched": 0,
                    "duration": duration_ms,
                },
            }))
            .unwrap()
        };
        let read = |item: LibraryItem| {
            let found = select([&item]).pop()?;
            assert!(found.progress().is_finite());
            Some((found.standing, found.resume.offset_secs))
        };
        // The core moved on to the next episode, one millisecond in.
        let next = Some((Standing::Next, 0.0));
        assert_eq!(read(show("series", "s:2:1", 1, 2_400_000)), next);
        assert_eq!(read(show("anime", "s:2:1", 1, 0)), next);
        assert_eq!(read(show("series", "s:2:1", 29_000, 2_400_000)), next);
        let ended = Some((Standing::Ended, 0.0));
        assert_eq!(read(show("series", "s:1:1", 250_000, 300_000)), ended);
        // Finished with nothing after it, or taken off the row.
        assert_eq!(read(show("series", "s:1:1", 0, 2_400_000)), None);
        // Neither a film nor a title that plays whole has a next episode.
        assert_eq!(read(show("movie", "s", 1, 2_400_000)), None);
        assert_eq!(read(show("other", "s", 1, 2_400_000)), None);
    }

    #[test]
    fn orders_by_last_watched_with_mtime_fallback_then_id() {
        let cases = [
            Case {
                mtime: T3,
                ..case("old-watch-new-mtime")
            },
            Case {
                last_watched: None,
                mtime: T2,
                ..case("mtime-only")
            },
            Case {
                last_watched: Some(T3),
                ..case("newest")
            },
            case("b-tie"),
            case("a-tie"),
        ];
        assert_eq!(
            ids(&cases),
            [
                "newest",
                "mtime-only",
                "a-tie",
                "b-tie",
                "old-watch-new-mtime"
            ]
        );
    }

    #[test]
    fn keeps_the_twenty_newest_of_twenty_five() {
        let names: Vec<String> = (0..25).map(|n| format!("f{n:02}")).collect();
        let stamps: Vec<String> = (1..=25)
            .map(|d| format!("2024-03-{d:02}T00:00:00Z"))
            .collect();
        let cases: Vec<Case> = names
            .iter()
            .zip(&stamps)
            .map(|(id, at)| Case {
                last_watched: Some(at),
                ..case(id)
            })
            .collect();
        assert_eq!(
            ids(&cases),
            [
                "f24", "f23", "f22", "f21", "f20", "f19", "f18", "f17", "f16", "f15", "f14", "f13",
                "f12", "f11", "f10", "f09", "f08", "f07", "f06", "f05"
            ]
        );
    }

    #[test]
    fn shows_between_episodes_leave_room_for_what_is_part_way() {
        let item = |id: String, kind: &str, offset_ms: u64, day: usize| -> LibraryItem {
            let at = format!("2024-{:02}-{:02}T00:00:00Z", 1 + day / 28, 1 + day % 28);
            serde_json::from_value(json!({
                "_id": id, "name": "n", "type": kind, "removed": false, "temp": false,
                "_mtime": at, "state": {
                    "video_id": "v", "timeWatched": 0, "timeOffset": offset_ms,
                    "overallTimeWatched": 0, "timesWatched": 0, "flaggedWatched": 0,
                    "duration": 7_200_000,
                },
            }))
            .unwrap()
        };
        let mut library = vec![item("film".into(), "movie", 600_000, 0)];
        library.extend((1..=45).map(|day| item(format!("show{day}"), "series", 1, day)));
        let found = select(&library);
        assert_eq!(found.len(), BETWEEN + 1);
        assert_eq!(found.last().unwrap().film.id, "film");
    }

    #[test]
    fn maps_film_and_resume() {
        let items: Vec<LibraryItem> = vec![
            serde_json::from_value(json!({
                "_id": "m", "name": "Heat", "type": "movie", "removed": false,
                "temp": false, "_mtime": T1, "poster": "https://img.test/m.jpg",
                "state": {
                    "video_id": "m", "timeWatched": 0, "timeOffset": 1_800_000, "overallTimeWatched": 0,
                    "timesWatched": 0, "flaggedWatched": 0, "duration": 7_200_000,
                },
            }))
            .unwrap(),
        ];
        let picked = select(&items);
        assert_eq!(
            picked,
            [ContinueItem {
                film: FilmMeta {
                    id: "m".into(),
                    kind: Kind::Movie,
                    name: "Heat".into(),
                    poster: Some("https://img.test/m.jpg".parse().unwrap()),
                },
                resume: ResumePoint {
                    offset_secs: 1800.0,
                    duration_secs: 7200.0,
                    video_id: Some("m".into()),
                },
                standing: Standing::InProgress,
            }]
        );
        assert_eq!(picked[0].progress(), 0.25);
    }
}
