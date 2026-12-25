//! When a title's intro, recap and credits play, as viewers timed them: IntroDB by IMDb id, and
//! AniSkip by MyAnimeList id. Nothing here is worth an error: a title nobody timed, a service that
//! is down and an answer that makes no sense all leave the player without a button.
use crate::{
    addons::Kind,
    metadata_http::MetadataClient,
    net::Class,
    store::{Key, Store},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const INTRODB: &str = "https://api.introdb.app";
const ANISKIP: &str = "https://api.aniskip.com";
const TIMEOUT: Duration = Duration::from_secs(6);
/// The largest answer read; a real one is under 2 KiB.
const MAX_BODY: usize = 64 * 1024;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// How long timings are reused, and how long a title nobody has timed yet is left alone.
const TIMED_FOR_MS: i64 = 14 * DAY_MS;
const UNTIMED_FOR_MS: i64 = DAY_MS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipKind {
    Intro,
    Recap,
    Credits,
}

/// A part of a title, in seconds from its start.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkipSegment {
    pub kind: SkipKind,
    pub start: f64,
    pub end: f64,
}

impl SkipSegment {
    fn new(kind: SkipKind, start: Option<f64>, end: Option<f64>) -> Option<Self> {
        let (start, end) = (start?, end?);
        let segment = Self { kind, start, end };
        segment.valid().then_some(segment)
    }

    fn valid(&self) -> bool {
        self.start.is_finite() && self.end.is_finite() && 0.0 <= self.start && self.start < self.end
    }
}

/// A title as the service that times it knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkipTitle {
    Film {
        imdb: String,
    },
    Episode {
        imdb: String,
        season: u32,
        episode: u32,
    },
    Anime {
        mal: u32,
        episode: u32,
    },
}

impl SkipTitle {
    /// What to ask about for `video_id` of the title `film_id`. `numbered` is the season and
    /// episode its addon gave it. `None` when neither id is one these services know, as for a
    /// file from this computer.
    pub fn of(
        kind: Kind,
        film_id: &str,
        video_id: &str,
        numbered: Option<(u32, u32)>,
    ) -> Option<Self> {
        let number = numbered.map(|(_, episode)| episode);
        let anime = |id: &str| {
            let (mal, episode) = mal_id(kind, id)?;
            let whole = (kind == Kind::Movie).then_some(1);
            let episode = episode.or(number).or(whole).filter(|n| *n > 0)?;
            Some(Self::Anime { mal, episode })
        };
        let episode = |imdb: &str, (season, episode): (u32, u32)| {
            (is_imdb(imdb) && episode > 0).then(|| Self::Episode {
                imdb: imdb.to_owned(),
                season,
                episode,
            })
        };
        let imdb = || {
            // Another database's numbers in an id say nothing IntroDB knows.
            if let Some((imdb, place)) = episode_id(video_id).filter(|(id, _)| is_imdb(id)) {
                return episode(imdb, place);
            }
            if let Some(place) = numbered {
                return episode(film_id, place);
            }
            let id = [video_id, film_id].into_iter().find(|id| is_imdb(id))?;
            (kind == Kind::Movie).then(|| Self::Film { imdb: id.into() })
        };
        anime(video_id).or_else(imdb).or_else(|| anime(film_id))
    }

    /// Its name in the cache. AniSkip answers for one length of an episode, so that is part of it.
    fn key(&self, duration: f64) -> Option<Key> {
        let id = match self {
            Self::Film { imdb } => imdb.clone(),
            Self::Episode {
                imdb,
                season,
                episode,
            } => format!("{imdb}:{season}:{episode}"),
            Self::Anime { mal, episode } => format!("mal:{mal}:{episode}:{duration:.0}"),
        };
        Key::skips(&id).ok()
    }
}

fn is_imdb(id: &str) -> bool {
    id.strip_prefix("tt").is_some_and(|digits| {
        (5..=10).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
    })
}

/// `tt0903747:2:5` as the show, the season and the episode.
fn episode_id(id: &str) -> Option<(&str, (u32, u32))> {
    let mut parts = id.split(':');
    let imdb = parts.next()?;
    let place = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    parts.next().is_none().then_some((imdb, place))
}

/// `mal:12345:1` as the show and, when it is there, the episode. A bare number only counts for an
/// anime: anywhere else it could be any database's.
fn mal_id(kind: Kind, id: &str) -> Option<(u32, Option<u32>)> {
    let id = match id.strip_prefix("mal:") {
        Some(id) => id,
        None if kind == Kind::Anime => id,
        None => return None,
    };
    let mut parts = id.split(':');
    let mal = parts.next()?.parse().ok().filter(|mal| *mal > 0)?;
    let episode = match parts.next_back() {
        Some(episode) => Some(episode.parse().ok()?),
        None => None,
    };
    Some((mal, episode))
}

#[derive(Clone)]
pub struct SkipClient {
    client: MetadataClient,
    introdb: String,
    aniskip: String,
}

impl SkipClient {
    pub fn new() -> reqwest::Result<Self> {
        let client = MetadataClient::new(TIMEOUT, |builder| {
            builder.user_agent(crate::http::USER_AGENT)
        })?;
        Ok(Self {
            client,
            introdb: INTRODB.into(),
            aniskip: ANISKIP.into(),
        })
    }

    /// The same client, whose requests wait their turn as `class`.
    pub fn at(&self, class: Class) -> Self {
        Self {
            client: self.client.at(class),
            ..self.clone()
        }
    }

    /// The parts of `title` that can be skipped in a file `duration` seconds long, from `store`
    /// when it was asked lately. Only a real answer is kept, so a failure is tried again.
    pub async fn segments(
        &self,
        store: Option<&Store>,
        title: &SkipTitle,
        duration: f64,
    ) -> Vec<SkipSegment> {
        let key = title.key(duration);
        let kept = store.zip(key.as_ref());
        if let Some(segments) = kept.and_then(|(store, key)| cached(store, key)) {
            return segments;
        }
        let Some(segments) = self.fetch(title, duration).await else {
            return vec![];
        };
        if let Some((store, key)) = kept
            && let Ok(bytes) = serde_json::to_vec(&segments)
        {
            let _ = store.set(key, &bytes);
        }
        segments
    }

    /// `None` when there was no answer to keep.
    async fn fetch(&self, title: &SkipTitle, duration: f64) -> Option<Vec<SkipSegment>> {
        let http = &self.client.http;
        let introdb = || http.get(format!("{}/segments", self.introdb));
        let (request, read): (_, Reader) = match title {
            SkipTitle::Film { imdb } => (
                introdb().query(&[("imdb_id", imdb.as_str()), ("is_movie", "true")]),
                introdb_segments,
            ),
            SkipTitle::Episode {
                imdb,
                season,
                episode,
            } => (
                introdb()
                    .query(&[("imdb_id", imdb)])
                    .query(&[("season", season), ("episode", episode)]),
                introdb_segments,
            ),
            SkipTitle::Anime { mal, episode } => (
                // It refuses a request without a length; zero matches a file of any length.
                http.get(format!("{}/v2/skip-times/{mal}/{episode}", self.aniskip))
                    .query(&[("types", "op"), ("types", "ed"), ("types", "recap")])
                    .query(&[("episodeLength", format!("{duration:.3}"))]),
                aniskip_segments,
            ),
        };
        let _permit = self.client.class.admit().await;
        let mut response = request.send().await.ok()?;
        match response.status().as_u16() {
            404 => return Some(vec![]),
            200..=299 => {}
            _ => return None,
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if body.len() + chunk.len() > MAX_BODY {
                return None;
            }
            body.extend_from_slice(&chunk);
        }
        read(&serde_json::from_slice(&body).ok()?)
    }
}

/// Reads a service's answer; `None` when it isn't one.
type Reader = fn(&Value) -> Option<Vec<SkipSegment>>;

fn cached(store: &Store, key: &Key) -> Option<Vec<SkipSegment>> {
    let entry = store.get_entry(key).ok()??;
    let segments: Vec<SkipSegment> = serde_json::from_slice(&entry.value).ok()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let age = i64::try_from(now.as_millis()).ok()? - entry.updated_at;
    let life = if segments.is_empty() {
        UNTIMED_FOR_MS
    } else {
        TIMED_FOR_MS
    };
    (age < life && segments.iter().all(SkipSegment::valid)).then_some(segments)
}

/// Either a segment under each part's name, or the older answer: one intro on its own.
fn introdb_segments(answer: &Value) -> Option<Vec<SkipSegment>> {
    let answer = answer.as_object()?;
    let segment = |kind, part: &Map<String, Value>| {
        let at = |name: &str| part.get(name)?.as_f64();
        SkipSegment::new(kind, at("start_sec"), at("end_sec"))
    };
    let mut segments: Vec<_> = [
        (SkipKind::Intro, "intro"),
        (SkipKind::Recap, "recap"),
        (SkipKind::Credits, "outro"),
    ]
    .into_iter()
    .filter_map(|(kind, name)| segment(kind, answer.get(name)?.as_object()?))
    .collect();
    if segments.is_empty() {
        segments.extend(segment(SkipKind::Intro, answer));
    }
    Some(segments)
}

fn aniskip_segments(answer: &Value) -> Option<Vec<SkipSegment>> {
    let results = answer.get("results")?.as_array()?;
    let segments = results.iter().filter_map(|result| {
        let kind = match result["skipType"].as_str()? {
            "op" => SkipKind::Intro,
            "recap" => SkipKind::Recap,
            "ed" => SkipKind::Credits,
            _ => return None,
        };
        let at = |name: &str| result["interval"][name].as_f64();
        SkipSegment::new(kind, at("startTime"), at("endTime"))
    });
    Some(segments.collect())
}

#[cfg(test)]
mod tests;
