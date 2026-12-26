//! Letterboxd, IMDb and Rotten Tomatoes scores from MDBList, asked with the user's own key or through the invite service,
//! which adds Panorama's. One request answers for many cards.
use crate::{addons::Kind, metadata_http::MetadataClient, net::Class, party::code::SHORT_HOST};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, fmt, time::Duration};

const API: &str = "https://api.mdblist.com";
/// The invite service's ratings, which carry Panorama's key on its side.
const SHARED: &str = "/v1/ratings";
const TIMEOUT: Duration = Duration::from_secs(15);
/// Titles MDBList answers for in one request.
const BATCH: usize = 200;
/// Titles the invite service answers for in one request.
pub const SHARED_BATCH: usize = 20;

/// MDBList fails in the same three ways TMDB does.
pub type MdbListError = crate::tmdb::TmdbError;

/// What a title scored, each when it has one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Scores {
    /// Letterboxd's average, out of five.
    pub letterboxd: Option<f32>,
    /// Out of ten.
    pub imdb: Option<f32>,
    /// The share of critics who liked it, Rotten Tomatoes' Tomatometer, as a percentage.
    pub tomatoes: Option<u8>,
}

impl Scores {
    /// From scores out of 100; `None` without any.
    fn of(letterboxd: Option<f64>, imdb: Option<f64>, tomatoes: Option<f64>) -> Option<Self> {
        let valid = |score: &f64| *score > 0.0 && *score <= 100.0;
        let scores = Self {
            letterboxd: letterboxd.filter(valid).map(|score| (score / 20.0) as f32),
            imdb: imdb.filter(valid).map(|score| (score / 10.0) as f32),
            tomatoes: tomatoes.filter(valid).map(|score| score.round() as u8),
        };
        (scores != Self::default()).then_some(scores)
    }
}

/// Which key a rating lookup uses.
#[derive(Clone, PartialEq, Eq)]
pub enum MdbListAccess {
    /// The user's own key, sent straight to MDBList.
    Own(String),
    /// Panorama's key, which the invite service adds; the app holds none.
    Shared,
}

impl fmt::Debug for MdbListAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Own(_) => "Own(..)",
            Self::Shared => "Shared",
        })
    }
}

#[derive(Clone)]
pub struct MdbListClient {
    client: MetadataClient,
}

impl MdbListClient {
    pub fn new() -> Result<Self, MdbListError> {
        let client =
            MetadataClient::new(TIMEOUT, |builder| builder).map_err(|_| MdbListError::Network)?;
        Ok(Self { client })
    }

    /// The same client, whose requests wait their turn as `class`.
    pub fn at(&self, class: Class) -> Self {
        Self {
            client: self.client.at(class),
        }
    }

    /// Whether MDBList accepts the key.
    pub async fn check(&self, key: &str) -> Result<(), MdbListError> {
        self.send(
            self.client
                .http
                .get(format!("{API}/user"))
                .query(&[("apikey", key.trim())]),
        )
        .await
        .map(|_| ())
    }

    /// Scores for `ids` of one kind, under the ids they were asked by. A title with none, or an id MDBList can't look up, is left out.
    pub async fn scores(
        &self,
        access: &MdbListAccess,
        kind: Kind,
        ids: &[String],
    ) -> Result<HashMap<String, Scores>, MdbListError> {
        let path = match kind {
            Kind::Movie => "movie",
            Kind::Series | Kind::Anime => "show",
            // An addon's own kinds don't say which list a title is in.
            Kind::Library | Kind::Other => return Ok(HashMap::new()),
        };
        let mut found = HashMap::new();
        let key = match access {
            MdbListAccess::Own(key) => key.trim(),
            MdbListAccess::Shared => {
                let asked: Vec<_> = ids.iter().filter(|id| known_id(id)).cloned().collect();
                for batch in asked.chunks(SHARED_BATCH) {
                    let answer = self.send(self.shared(path, batch)).await?;
                    found.extend(shared_scores(&answer));
                }
                return Ok(found);
            }
        };
        for provider in [Provider::Imdb, Provider::Tmdb] {
            let asked: Vec<_> = ids.iter().filter_map(|id| provider.asks(id)).collect();
            for batch in asked.chunks(BATCH) {
                let request = self
                    .client
                    .http
                    .post(format!("{API}/{}/{path}/", provider.name()))
                    .query(&[("apikey", key)])
                    .json(&json!({ "ids": batch }));
                let answer = self.send(request).await?;
                found.extend(scores(&answer, provider)?);
            }
        }
        Ok(found)
    }

    fn shared(&self, path: &str, ids: &[String]) -> reqwest::RequestBuilder {
        self.client
            .http
            .get(format!("https://{SHORT_HOST}{SHARED}/{path}"))
            .query(&[("ids", ids.join(","))])
    }

    /// A user's key goes in the query, where MDBList reads it, so no error may carry the address.
    async fn send(&self, request: reqwest::RequestBuilder) -> Result<Value, MdbListError> {
        let _permit = self.client.class.admit().await;
        let response = request.send().await.map_err(|_| MdbListError::Network)?;
        match response.status().as_u16() {
            401 | 403 => Err(MdbListError::Rejected),
            200..=299 => response.json().await.map_err(|_| MdbListError::Invalid),
            _ => Err(MdbListError::Network),
        }
    }
}

#[derive(Clone, Copy)]
enum Provider {
    Imdb,
    Tmdb,
}

impl Provider {
    fn name(self) -> &'static str {
        match self {
            Self::Imdb => "imdb",
            Self::Tmdb => "tmdb",
        }
    }

    /// `id` as this provider writes it, if it is one of its own.
    fn id(self, id: &str) -> Option<&str> {
        let digits =
            |text: &str| (1..=12).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
        match self {
            Self::Imdb => id.strip_prefix("tt").is_some_and(digits).then_some(id),
            Self::Tmdb => id
                .strip_prefix("tmdb:")
                .filter(|id| digits(id) && id.len() <= 10 && !id.starts_with('0')),
        }
    }

    /// `id` as a request names it: MDBList reads TMDB's as numbers.
    fn asks(self, id: &str) -> Option<Value> {
        let id = self.id(id)?;
        match self {
            Self::Imdb => Some(id.into()),
            Self::Tmdb => id.parse::<u64>().ok().map(Value::from),
        }
    }

    /// The id a title in the answer was asked by.
    fn asked_by(self, title: &Value) -> Option<String> {
        match self {
            Self::Imdb => [&title["ids"]["imdb"], &title["imdb_id"]]
                .into_iter()
                .find_map(Value::as_str)
                .map(str::to_owned),
            Self::Tmdb => title["ids"]["tmdb"].as_u64().map(|id| format!("tmdb:{id}")),
        }
    }
}

/// Whose id `id` is, if MDBList can look it up. Each provider costs a request of its own.
pub fn provider(id: &str) -> Option<&'static str> {
    [Provider::Imdb, Provider::Tmdb]
        .into_iter()
        .find(|provider| provider.id(id).is_some())
        .map(Provider::name)
}

fn known_id(id: &str) -> bool {
    provider(id).is_some()
}

/// The invite service answers with scores by the id asked.
fn shared_scores(answer: &Value) -> HashMap<String, Scores> {
    answer
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(id, title)| {
            let score = |source: &str, scale: f64| title[source].as_f64().map(|it| it * scale);
            let scores = Scores::of(
                score("letterboxd", 20.0),
                score("imdb", 10.0),
                score("tomatoes", 1.0),
            )?;
            Some((id.clone(), scores))
        })
        .collect()
}

fn scores(answer: &Value, provider: Provider) -> Result<HashMap<String, Scores>, MdbListError> {
    Ok(answer
        .as_array()
        .ok_or(MdbListError::Invalid)?
        .iter()
        .filter_map(|title| {
            let ratings = title["ratings"].as_array()?;
            // `score` is out of 100 for every source; `value` is Letterboxd's doubled.
            let score = |source: &str| {
                let rating = ratings.iter().find(|rating| rating["source"] == source)?;
                rating["score"].as_f64()
            };
            let scores = Scores::of(score("letterboxd"), score("imdb"), score("tomatoes"))?;
            Some((provider.asked_by(title)?, scores))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_come_back_under_the_ids_they_were_asked_by() {
        let answer = json!([
            {"ids": {"imdb": "tt0133093", "tmdb": 603}, "ratings": [
                {"source": "imdb", "value": 8.7, "score": 87},
                {"source": "letterboxd", "value": 8.4, "score": 84},
                {"source": "tomatoes", "value": 83, "score": 83}]},
            {"imdb_id": "tt2", "ids": {"tmdb": 2}, "ratings": [
                {"source": "letterboxd", "value": 7.0, "score": 70}]},
            {"ids": {"imdb": "tt3", "tmdb": 3}, "ratings": [
                {"source": "letterboxd", "value": null, "score": null}]},
            {"ids": {"imdb": "tt4", "tmdb": 4}, "ratings": [
                {"source": "letterboxd", "value": 0, "score": 0},
                {"source": "tomatoes", "value": 96, "score": 96},
                {"source": "popcorn", "value": 97, "score": 97}]},
            {"ids": {"imdb": "tt5", "tmdb": 5}},
        ]);
        let title = |letterboxd, imdb, tomatoes| Scores {
            letterboxd,
            imdb,
            tomatoes,
        };
        let imdb = scores(&answer, Provider::Imdb).unwrap();
        assert_eq!(imdb.len(), 3);
        assert_eq!(imdb["tt0133093"], title(Some(4.2), Some(8.7), Some(83)));
        assert_eq!(imdb["tt2"], title(Some(3.5), None, None));
        assert_eq!(imdb["tt4"], title(None, None, Some(96)));
        let tmdb = scores(&answer, Provider::Tmdb).unwrap();
        assert_eq!(tmdb["tmdb:603"], title(Some(4.2), Some(8.7), Some(83)));
        assert!(scores(&json!({"error": "limit"}), Provider::Imdb).is_err());
        assert!(scores(&json!([]), Provider::Imdb).unwrap().is_empty());
    }

    #[test]
    fn each_provider_is_asked_only_for_its_own_ids() {
        assert_eq!(Provider::Imdb.id("tt0133093"), Some("tt0133093"));
        assert_eq!(Provider::Tmdb.id("tmdb:603"), Some("603"));
        assert_eq!(Provider::Tmdb.asks("tmdb:603"), Some(json!(603)));
        for id in [
            "kitsu:1",
            "tt",
            "tt1/../user",
            "tmdb:603?x",
            "tmdb:",
            "tmdb:0",
        ] {
            assert!(!known_id(id), "{id}");
        }
    }

    #[test]
    fn without_a_key_the_invite_service_is_asked_and_no_key_is_shown() {
        let client = MdbListClient::new().unwrap();
        let ids = ["tt0133093".to_owned(), "tmdb:603".to_owned()];
        let request = client.shared("movie", &ids).build().unwrap();
        assert_eq!(
            request.url().as_str(),
            "https://panorama.pbilly.dev/v1/ratings/movie?ids=tt0133093%2Ctmdb%3A603"
        );
        let answer = json!({
            "tt0133093": {"letterboxd": 4.2, "imdb": 8.7, "tomatoes": 83}, "tt2": null, "tt3": {"letterboxd": 9}
        });
        let expected = Scores {
            letterboxd: Some(4.2),
            imdb: Some(8.7),
            tomatoes: Some(83),
        };
        assert_eq!(
            shared_scores(&answer),
            [("tt0133093".to_owned(), expected)].into()
        );
        assert!(shared_scores(&json!([])).is_empty());
        assert_eq!(
            format!("{:?}", MdbListAccess::Own("secret".into())),
            "Own(..)"
        );
    }
}
