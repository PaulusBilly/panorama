//! A film's English and foreign titles from TMDB. Addons send one localized name and rarely the
//! original, so the film page asks TMDB for both: through the invite service, which adds
//! Panorama's key, or straight to TMDB with a key the user saved.
mod finds;
mod person;
use finds::{Finds, Found, Listed};
pub use person::{FoundPeople, FoundPerson, PersonCredit, PersonProfile};

use crate::{
    addons::{Episode, Kind},
    credits::text,
    metadata_http::MetadataClient,
    net::Class,
    party::code::SHORT_HOST,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fmt, sync::Arc, time::Duration};

const API: &str = "https://api.themoviedb.org/3";
/// The invite service's TMDB lookups, which carry Panorama's key on its side.
const SHARED: &str = "/v1/tmdb";
/// What a show's details are asked for with.
const SHOW_EXTRAS: &str = "alternative_titles,aggregate_credits,credits";
const TIMEOUT: Duration = Duration::from_secs(10);
/// TMDB's types for a romanized title, best first.
const TRANSLITERATED: [&str; 3] = [
    "transliterated title",
    "transliterated title (alternative spelling)",
    "alternative transliterated title",
];

/// The title shown on top and the one set under it.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Titles {
    pub english: String,
    /// The original title, romanized when TMDB has a transliteration; `None` for an English
    /// film or one whose original matches the English title.
    pub original: Option<String>,
    /// A series' main directors; empty for films, whose addons already name theirs.
    #[serde(default)]
    pub directors: Vec<String>,
    /// The code of the country it comes from, such as `GB`.
    #[serde(default)]
    pub country: Option<String>,
}

/// One episode as TMDB lists it, matched to an addon's by season and number.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct TmdbEpisode {
    pub season: u32,
    pub number: u32,
    pub title: Option<String>,
    pub overview: Option<String>,
    /// The full-size still; the image cache sizes it to its card.
    pub still: Option<String>,
    pub air_date: Option<String>,
    /// Minutes.
    #[serde(default)]
    pub runtime: Option<u32>,
}

/// A title's artwork on TMDB, full size; the image cache sizes it to its card.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Artwork {
    pub backdrop: Option<url::Url>,
    pub poster: Option<url::Url>,
    /// A film's IMDb id, when it was looked up by TMDB's.
    #[serde(default)]
    pub imdb: Option<String>,
    /// Who directed it, nobody included, when it was looked up by TMDB's id.
    #[serde(default)]
    pub directors: Option<Vec<String>>,
    /// The code of its country, when it was looked up by TMDB's id.
    #[serde(default)]
    pub country: Option<String>,
}

/// Which key a TMDB lookup uses.
#[derive(Clone, PartialEq, Eq)]
pub enum TmdbAccess {
    /// The user's own key, sent straight to TMDB.
    Own(String),
    /// Panorama's key, which the invite service adds; the app holds none.
    Shared,
}

impl fmt::Debug for TmdbAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Own(_) => "Own(..)",
            Self::Shared => "Shared",
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TmdbError {
    /// TMDB refused the user's key.
    Rejected,
    Network,
    Invalid,
}

#[derive(Clone)]
pub struct TmdbClient {
    client: MetadataClient,
    /// Shared by every clone, whatever its class.
    finds: Arc<Finds>,
}

impl TmdbClient {
    pub fn new() -> Result<Self, TmdbError> {
        let client = MetadataClient::new(TIMEOUT, crate::http::with_shared_connection)
            .map_err(|_| TmdbError::Network)?;
        Ok(Self {
            client,
            finds: Arc::default(),
        })
    }

    /// The same client, whose requests wait their turn as `class`.
    pub fn at(&self, class: Class) -> Self {
        Self {
            client: self.client.at(class),
            finds: self.finds.clone(),
        }
    }

    /// Whether TMDB accepts the key.
    pub async fn check(&self, key: &str) -> Result<(), TmdbError> {
        self.get(&TmdbAccess::Own(key.to_owned()), "/configuration", &[])
            .await
            .map(|_| ())
    }

    /// TMDB's own id for an IMDb or `tmdb:` film id; `None` when TMDB does not know it.
    async fn tmdb_id(
        &self,
        access: &TmdbAccess,
        kind: Kind,
        film_id: &str,
    ) -> Result<Option<u64>, TmdbError> {
        // An addon's own kinds don't say whether an id is a film's or a show's.
        if matches!(kind, Kind::Library | Kind::Other) {
            return Ok(None);
        }
        if let Some(id) = film_id.strip_prefix("tmdb:") {
            return id.parse().map(Some).map_err(|_| TmdbError::Invalid);
        }
        Ok(self.find(access, kind, film_id).await?.id)
    }

    /// What TMDB lists under an IMDb id; empty when it knows none of that kind.
    async fn find(&self, access: &TmdbAccess, kind: Kind, imdb: &str) -> Result<Listed, TmdbError> {
        if !is_imdb(imdb) {
            return Err(TmdbError::Invalid);
        }
        let fetch = async {
            let path = format!("/find/{imdb}");
            let query = [("external_source", "imdb_id")];
            let answer = self.send(access, &path, &query).await?;
            Ok(Found::from(&answer))
        };
        let found = (self.finds)
            .find(&self.client.class, access, imdb, fetch)
            .await?;
        Ok(if kind == Kind::Movie {
            found.movie
        } else {
            found.show
        })
    }

    /// A title's artwork; `None` when TMDB has neither a backdrop nor a poster for it.
    pub async fn artwork(
        &self,
        access: &TmdbAccess,
        kind: Kind,
        film_id: &str,
    ) -> Result<Option<Artwork>, TmdbError> {
        let Some(id) = film_id.strip_prefix("tmdb:") else {
            return Ok(self.find(access, kind, film_id).await?.artwork);
        };
        // TMDB numbers films and shows apart, and an addon's own kinds don't say which this is.
        if matches!(kind, Kind::Library | Kind::Other) {
            return Ok(None);
        }
        let id: u64 = id.parse().map_err(|_| TmdbError::Invalid)?;
        // The credits come along, so a card needs no second request for them. A show's are asked
        // for as `titles` does, whose answer the invite service then has already.
        let (path, append) = if kind == Kind::Movie {
            ("movie", "credits")
        } else {
            ("tv", SHOW_EXTRAS)
        };
        let query = [("language", "en-US"), ("append_to_response", append)];
        let listed = self.get(access, &format!("/{path}/{id}"), &query).await?;
        Ok(artwork_from(&listed))
    }

    /// A series' episodes in `seasons`, as TMDB lists them; `None` when TMDB does not know it.
    pub async fn episodes(
        &self,
        access: &TmdbAccess,
        film_id: &str,
        seasons: &[u32],
    ) -> Result<Option<Vec<TmdbEpisode>>, TmdbError> {
        let Some(id) = self.tmdb_id(access, Kind::Series, film_id).await? else {
            return Ok(None);
        };
        let mut episodes = vec![];
        // TMDB appends at most twenty seasons to one request.
        for chunk in seasons.chunks(20) {
            let append = chunk
                .iter()
                .map(|season| format!("season/{season}"))
                .collect::<Vec<_>>()
                .join(",");
            let details = self
                .get(
                    access,
                    &format!("/tv/{id}"),
                    &[("language", "en-US"), ("append_to_response", &append)],
                )
                .await?;
            episodes.extend(episodes_from_details(&details));
        }
        Ok(Some(episodes))
    }

    /// A film's titles; `None` when TMDB does not know it.
    pub async fn titles(
        &self,
        access: &TmdbAccess,
        kind: Kind,
        film_id: &str,
    ) -> Result<Option<Titles>, TmdbError> {
        let path = if kind == Kind::Movie { "movie" } else { "tv" };
        let Some(id) = self.tmdb_id(access, kind, film_id).await? else {
            return Ok(None);
        };
        let details = self
            .get(
                access,
                &format!("/{path}/{id}"),
                &[
                    ("language", "en-US"),
                    (
                        "append_to_response",
                        if kind == Kind::Movie {
                            "alternative_titles"
                        } else {
                            SHOW_EXTRAS
                        },
                    ),
                ],
            )
            .await?;
        Ok(titles_from_details(&details))
    }

    /// A lookup at `path`, through the invite service or straight to TMDB with the user's key.
    /// A v3 key (32 hex characters) goes in the query; anything else is a v4 read token.
    fn request(
        &self,
        access: &TmdbAccess,
        path: &str,
        query: &[(&str, &str)],
    ) -> reqwest::RequestBuilder {
        let key = match access {
            TmdbAccess::Shared => {
                return self
                    .client
                    .http
                    .get(format!("https://{SHORT_HOST}{SHARED}{path}"))
                    .query(query);
            }
            TmdbAccess::Own(key) => key.trim(),
        };
        let request = self.client.http.get(format!("{API}{path}")).query(query);
        if key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
            request.query(&[("api_key", key)])
        } else {
            request.bearer_auth(key)
        }
    }

    async fn get(
        &self,
        access: &TmdbAccess,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Value, TmdbError> {
        let _permit = self.client.class.admit().await;
        self.send(access, path, query).await
    }

    /// [`Self::get`] for a caller whose turn on the network it already is.
    async fn send(
        &self,
        access: &TmdbAccess,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Value, TmdbError> {
        let request = self.request(access, path, query);
        let response = request.send().await.map_err(|_| TmdbError::Network)?;
        match response.status().as_u16() {
            401 => return Err(TmdbError::Rejected),
            404 => return Ok(Value::Null),
            status if !(200..300).contains(&status) => return Err(TmdbError::Network),
            _ => {}
        }
        response.json().await.map_err(|_| TmdbError::Invalid)
    }
}

/// The full-size address of an image path TMDB sent.
fn image(path: &Value) -> Option<String> {
    let path = path.as_str().filter(|path| path.starts_with('/'))?;
    Some(format!("https://image.tmdb.org/t/p/original{path}"))
}

fn artwork_from(listed: &Value) -> Option<Artwork> {
    let found = |path: &str| image(&listed[path])?.parse().ok();
    let artwork = Artwork {
        backdrop: found("backdrop_path"),
        poster: found("poster_path"),
        imdb: (listed["imdb_id"].as_str())
            .filter(|id| is_imdb(id))
            .map(str::to_owned),
        directors: listed.get("credits").map(|_| directors(listed)),
        country: text(&listed["origin_country"][0]),
    };
    (artwork.backdrop.is_some() || artwork.poster.is_some()).then_some(artwork)
}

/// Every episode of the `season/N` responses appended to a show's details.
pub fn episodes_from_details(details: &Value) -> Vec<TmdbEpisode> {
    let Some(details) = details.as_object() else {
        return vec![];
    };
    details
        .iter()
        .filter(|(key, _)| key.starts_with("season/"))
        .flat_map(|(_, season)| season["episodes"].as_array().into_iter().flatten())
        .filter_map(|episode| {
            Some(TmdbEpisode {
                season: u32::try_from(episode["season_number"].as_u64()?).ok()?,
                number: u32::try_from(episode["episode_number"].as_u64()?).ok()?,
                title: text(&episode["name"]),
                // Whole: `text` stops at 200 characters, which a synopsis often passes.
                overview: episode["overview"]
                    .as_str()
                    .map(str::trim)
                    .filter(|overview| !overview.is_empty())
                    .map(str::to_owned),
                still: image(&episode["still_path"]),
                air_date: text(&episode["air_date"]),
                runtime: episode["runtime"]
                    .as_u64()
                    .and_then(|minutes| u32::try_from(minutes).ok())
                    .filter(|minutes| *minutes > 0),
            })
        })
        .collect()
}

/// Lay TMDB's stills and synopses over an addon's episodes, matched by season and number. The
/// addon's ids stay, since its streams are found by them, and so do its titles, which are often
/// typeset better; TMDB names only an episode the addon left blank or called "Episode 5".
///
/// Seasons are not always cut the same way, so an episode whose title and air date both disagree
/// with TMDB's is a different one and is left alone. A TMDB date after `today` (`YYYY-MM-DD`) is
/// not taken either: only the addon that supplies the streams can say an episode is not out.
pub fn enrich(episodes: &mut [Episode], tmdb: &[TmdbEpisode], today: &str) {
    for episode in episodes.iter_mut().filter(|episode| episode.numbered) {
        let Some(found) = tmdb
            .iter()
            .find(|found| (found.season, found.number) == (episode.season, episode.number))
        else {
            continue;
        };
        if !same_episode(episode, found) {
            continue;
        }
        if let Some(still) = found.still.as_deref().and_then(|url| url.parse().ok()) {
            episode.thumbnail = Some(still);
        }
        if let Some(overview) = &found.overview {
            episode.overview = Some(overview.clone());
        }
        if stand_in(&episode.title, episode.number)
            && let Some(title) = (found.title.as_ref()).filter(|t| !stand_in(t, episode.number))
        {
            episode.title = title.clone();
        }
        if episode.released.is_none() {
            episode.released = found.air_date.clone().filter(|date| date.as_str() <= today);
        }
        episode.runtime = found.runtime.or(episode.runtime);
    }
}

/// Whether the saved episodes include each season `asked` for. A series TMDB does not know has
/// none to wait for.
pub fn covers(saved: Option<&[TmdbEpisode]>, asked: &[u32]) -> bool {
    saved.is_none_or(|saved| {
        (asked.iter()).all(|season| saved.iter().any(|episode| episode.season == *season))
    })
}

/// Whether saved episodes are recent and complete enough not to be asked for again: under a day
/// old, with each season `asked` for, and a still and a real title for every episode the addon
/// dates up to `today`. An addon that leaves a date out never settles, as TMDB's date may be the
/// one that says the episode is out; neither does an empty `addon` list.
pub fn settled(
    saved: Option<&[TmdbEpisode]>,
    age_ms: i64,
    asked: &[u32],
    addon: &[Episode],
    today: &str,
) -> bool {
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    let Some(episodes) = saved else {
        return false;
    };
    let complete = |wanted: &Episode| {
        wanted.released.as_deref().is_some_and(|date| {
            date > today
                || episodes.iter().any(|found| {
                    (found.season, found.number) == (wanted.season, wanted.number)
                        && found.still.is_some()
                        && (found.title.as_deref())
                            .is_some_and(|title| !stand_in(title, wanted.number))
                })
        })
    };
    (0..DAY_MS).contains(&age_ms)
        && covers(saved, asked)
        && !addon.is_empty()
        && addon
            .iter()
            .filter(|episode| episode.numbered)
            .all(complete)
}

/// Whether `title` only repeats the episode's number.
fn stand_in(title: &str, number: u32) -> bool {
    let title = title.trim();
    title.is_empty() || title == format!("Episode {number}")
}

/// Whether TMDB's entry is the addon's episode: the title or the air date agrees, or neither
/// can be compared.
fn same_episode(episode: &Episode, found: &TmdbEpisode) -> bool {
    let day = |date: &str| chrono::NaiveDate::parse_from_str(date, "%F").ok();
    let dates = (episode.released.as_deref().and_then(day))
        .zip(found.air_date.as_deref().and_then(day))
        // Addons give the moment it aired in UTC, often a day after the local date.
        .map(|(addon, tmdb)| (addon - tmdb).num_days().abs() <= 1);
    let letters = |title: &str| -> String {
        let kept = title.chars().filter(|c| c.is_alphanumeric());
        kept.flat_map(char::to_lowercase).collect()
    };
    let titles = (found.title.as_deref())
        .filter(|title| !stand_in(title, episode.number))
        .filter(|_| !stand_in(&episode.title, episode.number))
        .map(|title| letters(title) == letters(&episode.title));
    match (dates, titles) {
        (None, None) => true,
        (dates, titles) => dates == Some(true) || titles == Some(true),
    }
}

fn is_imdb(id: &str) -> bool {
    id.strip_prefix("tt").is_some_and(|digits| {
        (1..=12).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
    })
}

/// Letters only from the Latin blocks, so a romanized title can stand in for the original.
fn latin(title: &str) -> bool {
    title
        .chars()
        .filter(|c| c.is_alphabetic())
        .all(|c| c <= '\u{024F}' || ('\u{1E00}'..='\u{1EFF}').contains(&c))
}

/// The English title on top; under it the original if Latin, else the origin country's
/// transliteration, else the original script.
pub fn titles_from_details(details: &Value) -> Option<Titles> {
    let english = text(&details["title"]).or_else(|| text(&details["name"]))?;
    let original = text(&details["original_title"]).or_else(|| text(&details["original_name"]));
    let original = original
        .filter(|_| details["original_language"].as_str() != Some("en"))
        .map(|original| {
            if latin(&original) {
                return original;
            }
            transliteration(details).unwrap_or(original)
        })
        .filter(|original| original.to_lowercase() != english.to_lowercase());
    Some(Titles {
        english,
        original,
        directors: directors(details),
        country: text(&details["origin_country"][0]),
    })
}

/// A film's directors; for a series everyone who directed an episode, most episodes first, as
/// Letterboxd lists them, or its own crew's directors while its episodes carry no credits.
fn directors(details: &Value) -> Vec<String> {
    let crew = |credits: &str| details[credits]["crew"].as_array().into_iter().flatten();
    let mut directors: Vec<(u64, String)> = crew("aggregate_credits")
        .filter_map(|member| {
            let episodes: u64 = member["jobs"]
                .as_array()?
                .iter()
                .filter(|job| job["job"].as_str() == Some("Director"))
                .map(|job| job["episode_count"].as_u64().unwrap_or(1))
                .sum();
            (episodes > 0)
                .then(|| text(&member["name"]))?
                .map(|name| (episodes, name))
        })
        .collect();
    if directors.is_empty() {
        directors = crew("credits")
            .filter(|member| member["job"].as_str() == Some("Director"))
            .filter_map(|member| Some((1, text(&member["name"])?)))
            .collect();
    }
    // Stable, so directors with as many episodes keep TMDB's order.
    directors.sort_by_key(|(episodes, _)| std::cmp::Reverse(*episodes));
    let mut names: Vec<String> = vec![];
    for (_, name) in directors {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    // ponytail: four fit a card and the byline; a long-running show's full list would not.
    names.truncate(4);
    names
}

fn transliteration(details: &Value) -> Option<String> {
    let alternatives = &details["alternative_titles"];
    let list = alternatives["titles"]
        .as_array()
        .or_else(|| alternatives["results"].as_array())?;
    let countries: Vec<&str> = details["origin_country"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .chain(
            details["production_countries"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|country| country["iso_3166_1"].as_str()),
        )
        .collect();
    TRANSLITERATED.iter().find_map(|kind| {
        list.iter()
            .filter(|alt| {
                alt["type"]
                    .as_str()
                    .is_some_and(|t| t.eq_ignore_ascii_case(kind))
            })
            .filter(|alt| {
                alt["iso_3166_1"]
                    .as_str()
                    .is_some_and(|country| countries.contains(&country))
            })
            .filter_map(|alt| text(&alt["title"]))
            .find(|title| latin(title))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        guarded::fixture::{Origin, body},
        net::{Network, Priority},
    };
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const FILM: &str = "tt0111161";
    const SHOW: &str = "tt0903747";

    /// TMDB behind the invite service, and a client that asks it.
    async fn answering(
        answer: impl Fn(&str) -> String + Send + Sync + 'static,
    ) -> (Origin, TmdbClient) {
        let origin = Origin::start(move |line| {
            let path = line.split(' ').nth(1).unwrap();
            answer(path.strip_prefix(SHARED).unwrap())
        })
        .await;
        let http = reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .resolve(SHORT_HOST, origin.address)
            .add_root_certificate(origin.certificate.clone())
            .build()
            .unwrap();
        let mut client = TmdbClient::new().unwrap();
        client.client.http = http;
        (origin, client)
    }

    fn status(code: u16) -> String {
        format!("HTTP/1.1 {code} No\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
    }

    /// Knows one film and one show.
    fn tmdb(path: &str) -> String {
        let answer = match path.split('?').next().unwrap() {
            "/find/tt0111161" => json!({
                "movie_results": [{ "id": 278, "backdrop_path": "/film.jpg" }], "tv_results": [],
            }),
            "/find/tt0903747" => json!({
                "movie_results": [], "tv_results": [{ "id": 1396, "poster_path": "/show.jpg" }],
            }),
            "/movie/278" => json!({ "title": "The Shawshank Redemption" }),
            "/tv/1396" => json!({ "name": "Breaking Bad", "season/1": { "episodes": [
                { "season_number": 1, "episode_number": 1, "name": "Pilot" },
            ]}}),
            _ => return status(404),
        };
        body(&answer.to_string())
    }

    /// The lookups `origin` was sent, sorted.
    fn sent(origin: &Origin) -> Vec<String> {
        let asked = origin.asked.lock().unwrap();
        let mut paths: Vec<String> = asked
            .iter()
            .map(|head| {
                let path = head.split([' ', '?']).nth(1).unwrap();
                path.strip_prefix(SHARED).unwrap().to_owned()
            })
            .collect();
        paths.sort_unstable();
        paths
    }

    #[tokio::test]
    async fn a_films_artwork_and_titles_find_it_once() {
        let (origin, client) = answering(tmdb).await;
        let access = TmdbAccess::Shared;
        let art = client.artwork(&access, Kind::Movie, FILM).await.unwrap();
        let backdrop = art.unwrap().backdrop.unwrap();
        assert_eq!(
            backdrop.as_str(),
            "https://image.tmdb.org/t/p/original/film.jpg"
        );
        // Another priority's client is still the same client.
        let guessing = client.at(Network::default().class(Priority::Speculative));
        let titles = guessing.titles(&access, Kind::Movie, FILM).await.unwrap();
        assert_eq!(titles.unwrap().english, "The Shawshank Redemption");
        // The same id asked about as a show is answered from the film's lookup.
        let show = client.titles(&access, Kind::Series, FILM).await;
        assert_eq!(show, Ok(None));
        assert_eq!(sent(&origin), ["/find/tt0111161", "/movie/278"]);
    }

    #[tokio::test]
    async fn a_shows_page_finds_it_once() {
        let (origin, client) = answering(tmdb).await;
        let access = TmdbAccess::Shared;
        let (art, titles, episodes) = tokio::join!(
            client.artwork(&access, Kind::Series, SHOW),
            client.titles(&access, Kind::Series, SHOW),
            client.episodes(&access, SHOW, &[1]),
        );
        assert!(art.unwrap().unwrap().poster.is_some());
        assert_eq!(titles.unwrap().unwrap().english, "Breaking Bad");
        assert_eq!(episodes.unwrap().unwrap().len(), 1);
        assert_eq!(sent(&origin), ["/find/tt0903747", "/tv/1396", "/tv/1396"]);
    }

    #[tokio::test]
    async fn a_title_tmdb_does_not_know_is_asked_about_once() {
        let (origin, client) = answering(tmdb).await;
        let access = TmdbAccess::Shared;
        let art = client.artwork(&access, Kind::Movie, "tt404").await;
        assert_eq!(art, Ok(None));
        let titles = client.titles(&access, Kind::Movie, "tt404").await;
        assert_eq!(titles, Ok(None));
        assert_eq!(sent(&origin), ["/find/tt404"]);
    }

    #[tokio::test]
    async fn artwork_by_tmdbs_id_brings_the_credits_along() {
        let (origin, client) = answering(|path| {
            // The fixture keeps requests in lower case.
            let film = "/movie/1398?language=en-us&append_to_response=credits";
            assert_eq!(path, film);
            let answer = json!({
                "backdrop_path": "/a.jpg", "imdb_id": "tt0079944", "origin_country": ["SU"],
                "credits": { "crew": [
                    { "job": "Writer", "name": "Arkadi Strugatsky" },
                    { "job": "Director", "name": "Andrei Tarkovsky" },
                ]},
            });
            body(&answer.to_string())
        })
        .await;
        let art = client
            .artwork(&TmdbAccess::Shared, Kind::Movie, "tmdb:1398")
            .await;
        let art = art.unwrap().unwrap();
        assert_eq!(art.imdb.as_deref(), Some("tt0079944"));
        assert_eq!(art.directors.unwrap(), ["Andrei Tarkovsky"]);
        assert_eq!(art.country.as_deref(), Some("SU"));
        assert_eq!(sent(&origin).len(), 1);
    }

    #[tokio::test]
    async fn a_tmdb_number_of_an_unknown_kind_is_not_taken_for_a_show() {
        let (origin, client) = answering(tmdb).await;
        for kind in [Kind::Other, Kind::Library] {
            let art = client.artwork(&TmdbAccess::Shared, kind, "tmdb:1396").await;
            assert_eq!(art, Ok(None));
        }
        assert!(sent(&origin).is_empty());
    }

    #[tokio::test]
    async fn a_failed_lookup_is_asked_again() {
        let asked = AtomicUsize::new(0);
        let (origin, client) = answering(move |path| match asked.fetch_add(1, Ordering::SeqCst) {
            0 => status(503),
            1 => status(401),
            2 => body("not json"),
            _ => tmdb(path),
        })
        .await;
        let access = TmdbAccess::Shared;
        for failure in [TmdbError::Network, TmdbError::Rejected, TmdbError::Invalid] {
            let art = client.artwork(&access, Kind::Movie, FILM).await;
            assert_eq!(art, Err(failure));
        }
        let art = client.artwork(&access, Kind::Movie, FILM).await;
        assert!(art.unwrap().is_some());
        assert_eq!(sent(&origin).len(), 4);
    }

    #[test]
    fn a_season_tmdb_was_never_asked_about_is_not_covered() {
        let episode = |season| TmdbEpisode {
            season,
            number: 1,
            ..Default::default()
        };
        let saved = [episode(1), episode(2)];
        assert!(covers(Some(&saved), &[1, 2]));
        assert!(!covers(Some(&saved), &[1, 2, 3]));
        assert!(covers(None, &[1]), "TMDB does not know the show");
    }

    #[test]
    fn saved_episodes_are_asked_for_again_unless_recent_and_complete() {
        const HOUR: i64 = 60 * 60 * 1000;
        let today = "2026-03-10";
        let found = |number: u32| TmdbEpisode {
            season: 1,
            number,
            title: Some(format!("Title {number}")),
            still: Some("https://image.tmdb.org/t/p/original/a.jpg".into()),
            ..Default::default()
        };
        let listed = |number: u32, released: Option<&str>| Episode {
            id: format!("tt1:1:{number}"),
            season: 1,
            number,
            numbered: true,
            title: format!("Episode {number}"),
            overview: None,
            thumbnail: None,
            released: released.map(str::to_owned),
            runtime: None,
            streams: None,
        };
        let saved = [found(1), found(2)];
        let addon = [listed(1, Some("2026-03-01")), listed(2, Some(today))];
        let ask = |saved: &[TmdbEpisode], age, addon: &[Episode]| {
            settled(Some(saved), age, &[1], addon, today)
        };

        assert!(ask(&saved, HOUR, &addon));
        assert!(!ask(&saved, 24 * HOUR, &addon), "a day old");
        assert!(!settled(None, HOUR, &[1], &addon, today), "unknown show");
        assert!(
            !settled(Some(&saved), HOUR, &[1, 2], &addon, today),
            "a missing season"
        );
        assert!(!ask(&saved, HOUR, &[]), "nothing from the addon");
        assert!(!ask(&saved[..1], HOUR, &addon), "TMDB lacks an aired one");

        let mut bare = saved.clone();
        bare[1].still = None;
        assert!(!ask(&bare, HOUR, &addon), "a missing still");
        let mut unnamed = saved.clone();
        unnamed[1].title = Some("Episode 2".into());
        assert!(!ask(&unnamed, HOUR, &addon), "a stand-in title");

        let undated = [listed(1, Some("2026-03-01")), listed(2, None)];
        assert!(!ask(&saved, HOUR, &undated), "an undated addon episode");
        let upcoming = [listed(1, Some("2026-03-01")), listed(3, Some("2026-03-17"))];
        assert!(ask(&saved, HOUR, &upcoming), "not out yet");
    }

    #[test]
    fn shared_lookups_go_to_the_invite_service_without_a_key() {
        let client = TmdbClient::new().unwrap();
        let query = [("language", "en-US"), ("append_to_response", "season/1")];
        let shared = client
            .request(&TmdbAccess::Shared, "/tv/1396", &query)
            .build()
            .unwrap();
        assert_eq!(
            shared.url().as_str(),
            "https://panorama.pbilly.dev/v1/tmdb/tv/1396?language=en-US&append_to_response=season%2F1"
        );
        assert!(shared.headers().get("authorization").is_none());

        let key = "0123456789abcdef0123456789abcdef";
        let own = client
            .request(&TmdbAccess::Own(key.into()), "/tv/1396", &query)
            .build()
            .unwrap();
        assert_eq!(own.url().host_str(), Some("api.themoviedb.org"));
        assert!(
            own.url()
                .query()
                .unwrap()
                .ends_with(&format!("api_key={key}"))
        );

        let token = client
            .request(
                &TmdbAccess::Own("eyJ.read.token".into()),
                "/configuration",
                &[],
            )
            .build()
            .unwrap();
        assert_eq!(token.headers()["authorization"], "Bearer eyJ.read.token");
        assert_eq!(format!("{:?}", TmdbAccess::Own(key.into())), "Own(..)");
    }

    #[test]
    fn artwork_is_full_size_and_a_title_without_any_has_none() {
        let listed = json!({ "id": 278, "backdrop_path": "/a.jpg", "poster_path": null });
        let art = artwork_from(&listed).unwrap();
        assert_eq!(
            art.backdrop.unwrap().as_str(),
            "https://image.tmdb.org/t/p/original/a.jpg"
        );
        assert_eq!(art.poster, None);
        let elsewhere = json!({ "backdrop_path": "@example.com/a.jpg", "poster_path": null });
        assert_eq!(artwork_from(&elsewhere), None);
        assert_eq!(artwork_from(&Value::Null), None);
    }

    #[test]
    fn tmdb_episodes_dress_the_addons_and_keep_their_ids() {
        let details = json!({
            "name": "Silo",
            "season/1": {"episodes": [
                {"season_number": 1, "episode_number": 1, "name": "Freedom Day",
                 "overview": "Sheriff Becker's plans...", "still_path": "/a.jpg",
                 "air_date": "2023-05-05", "runtime": 61},
                {"season_number": 1, "episode_number": 2, "name": "Episode 2",
                 "overview": "", "still_path": null, "air_date": "2023-05-05"},
            ]},
        });
        let tmdb = episodes_from_details(&details);
        assert_eq!(tmdb.len(), 2);
        assert_eq!(
            tmdb[0].still.as_deref(),
            Some("https://image.tmdb.org/t/p/original/a.jpg")
        );
        let addon = |number: u32, title: &str| Episode {
            id: format!("tt14688458:1:{number}"),
            season: 1,
            number,
            numbered: true,
            title: title.into(),
            overview: Some("Cinemeta's".into()),
            thumbnail: None,
            released: None,
            runtime: None,
            streams: None,
        };
        let mut episodes = vec![
            addon(1, "Episode 1"),
            addon(2, "Holston’s Pick"),
            addon(3, "Machines"),
        ];
        enrich(&mut episodes, &tmdb, "2026-01-01");
        assert_eq!(episodes[0].id, "tt14688458:1:1");
        assert_eq!(episodes[0].title, "Freedom Day", "TMDB names a stand-in");
        assert_eq!(
            episodes[0].thumbnail.as_ref().map(|url| url.as_str()),
            Some("https://image.tmdb.org/t/p/original/a.jpg")
        );
        assert_eq!(
            episodes[0].overview.as_deref(),
            Some("Sheriff Becker's plans...")
        );
        assert_eq!(episodes[0].released.as_deref(), Some("2023-05-05"));
        assert_eq!(episodes[0].runtime, Some(61));
        assert_eq!(episodes[1].runtime, None, "TMDB gave none");
        assert_eq!(
            episodes[1].title, "Holston’s Pick",
            "the addon's own title stays"
        );
        assert_eq!(
            episodes[1].overview.as_deref(),
            Some("Cinemeta's"),
            "an empty synopsis neither"
        );
        assert_eq!(episodes[1].thumbnail, None);
        assert_eq!(
            episodes[2].overview.as_deref(),
            Some("Cinemeta's"),
            "TMDB lacks it"
        );
    }

    #[test]
    fn a_differently_cut_season_keeps_the_addons_episodes() {
        let tmdb = |title: &str, air_date: &str| TmdbEpisode {
            season: 1,
            number: 1,
            title: Some(title.into()),
            overview: Some("TMDB's".into()),
            still: None,
            air_date: Some(air_date.into()),
            runtime: None,
        };
        let dressed = |title: &str, released: Option<&str>, tmdb: TmdbEpisode| {
            let mut episodes = [Episode {
                id: "tt1:1:1".into(),
                season: 1,
                number: 1,
                numbered: true,
                title: title.into(),
                overview: Some("Addon's".into()),
                thumbnail: None,
                released: released.map(Into::into),
                runtime: None,
                streams: None,
            }];
            enrich(&mut episodes, &[tmdb], "2024-06-01");
            let [episode] = episodes;
            (episode.overview.unwrap(), episode.released)
        };
        let overview = |title, released, tmdb| dressed(title, released, tmdb).0;
        let day = Some("2024-01-02");
        assert_eq!(
            overview("Pilot", day, tmdb("Other", "2020-01-01")),
            "Addon's"
        );
        assert_eq!(
            overview("Pilot", None, tmdb("Other", "2024-01-02")),
            "Addon's"
        );
        assert_eq!(
            overview("Pilot", day, tmdb("Piloto", "2024-01-01")),
            "TMDB's"
        );
        assert_eq!(
            overview("The Pilot!", day, tmdb("the pilot", "2020-01-01")),
            "TMDB's"
        );
        // TMDB's date is taken only for an episode already out, so it never holds one back.
        assert_eq!(dressed("Pilot", None, tmdb("Pilot", "2024-07-01")).1, None);
        assert_eq!(
            dressed("Pilot", None, tmdb("Pilot", "2024-05-01")).1,
            Some("2024-05-01".into())
        );
    }

    #[test]
    fn a_latin_original_sits_under_the_english_title() {
        let le_mepris = json!({
            "title": "Contempt", "original_title": "Le Mépris", "original_language": "fr",
            "origin_country": ["FR"],
        });
        assert_eq!(
            titles_from_details(&le_mepris),
            Some(Titles {
                english: "Contempt".into(),
                original: Some("Le Mépris".into()),
                directors: vec![],
                country: Some("FR".into()),
            })
        );
    }

    #[test]
    fn a_non_latin_original_uses_the_origin_countrys_transliteration() {
        let first_case = json!({
            "title": "First Case, Second Case", "original_title": "قضیه شکل اول، شکل دوم",
            "original_language": "fa", "origin_country": ["IR"],
            "alternative_titles": { "titles": [
                { "iso_3166_1": "US", "title": "First Case, Second Case", "type": "" },
                { "iso_3166_1": "IR", "title": "Ghazieh-e shekl-e aval", "type": "alternative transliterated title" },
                { "iso_3166_1": "IR", "title": "Ghazieh-e shekl-e aval, ghazieh-e shekl-e dou wom", "type": "transliterated title" },
            ]},
        });
        assert_eq!(
            titles_from_details(&first_case)
                .unwrap()
                .original
                .as_deref(),
            Some("Ghazieh-e shekl-e aval, ghazieh-e shekl-e dou wom")
        );
    }

    #[test]
    fn without_a_transliteration_the_original_script_stays() {
        let show = json!({
            "name": "Perfect Days", "original_name": "パーフェクト・デイズ",
            "original_language": "ja", "origin_country": ["JP"],
            "alternative_titles": { "results": [
                { "iso_3166_1": "DE", "title": "Perfekte Tage", "type": "transliterated title" },
            ]},
        });
        assert_eq!(
            titles_from_details(&show).unwrap().original.as_deref(),
            Some("パーフェクト・デイズ")
        );
    }

    #[test]
    fn a_series_lists_its_episode_directors_most_episodes_first() {
        let director = |name: &str, episodes: u64| {
            json!({ "name": name, "jobs": [
                { "job": "Director", "episode_count": episodes },
                { "job": "Writer", "episode_count": 9 },
            ]})
        };
        let show = |crew: Value| json!({ "name": "Show", "aggregate_credits": { "crew": crew } });
        let rotating = show(json!([
            director("A", 1),
            director("B", 3),
            director("C", 1),
            { "name": "Writer", "jobs": [{ "job": "Writer", "episode_count": 8 }] },
            director("D", 1),
            director("E", 1),
        ]));
        assert_eq!(
            titles_from_details(&rotating).unwrap().directors,
            ["B", "A", "C", "D"]
        );
        let unaired = json!({ "name": "Show", "aggregate_credits": { "crew": [] },
        "credits": { "crew": [
            { "name": "Christopher J. Byrne", "job": "Director" },
            { "name": "Terry Matalas", "job": "Executive Producer" },
        ]}});
        assert_eq!(
            titles_from_details(&unaired).unwrap().directors,
            ["Christopher J. Byrne"]
        );
        let film = json!({ "title": "Heat" });
        assert!(titles_from_details(&film).unwrap().directors.is_empty());
    }

    #[test]
    fn english_films_and_matching_titles_get_no_second_line() {
        let english =
            json!({ "title": "Heat", "original_title": "Heat (1995)", "original_language": "en" });
        assert_eq!(titles_from_details(&english).unwrap().original, None);
        let same =
            json!({ "title": "Amélie", "original_title": "AMÉLIE", "original_language": "fr" });
        assert_eq!(titles_from_details(&same).unwrap().original, None);
        assert_eq!(titles_from_details(&Value::Null), None);
    }
}
