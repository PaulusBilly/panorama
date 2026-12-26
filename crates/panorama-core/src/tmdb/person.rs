//! A person's portrait, roles, biography and films from TMDB.
use super::{TmdbAccess, TmdbClient, TmdbError, image, is_imdb};
use crate::{
    addons::{FilmDetails, Kind},
    credits::{fold_name, text},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use url::Url;

/// Most films kept for one person, best known first: more than the busiest career has.
const CREDITS: usize = 1000;
const BIOGRAPHY: usize = 4000;
const OVERVIEW: usize = 600;
/// Longest name asked for.
const NAME: usize = 100;

/// Someone who makes films, as TMDB describes them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PersonProfile {
    pub name: String,
    pub portrait: Option<Url>,
    /// The roles [`role`] and the cast name, what they are known for first.
    pub roles: Vec<String>,
    pub biography: Option<String>,
    pub credits: Vec<PersonCredit>,
}

/// One film or series someone worked on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PersonCredit {
    pub tmdb_id: u64,
    pub kind: Kind,
    pub title: String,
    /// `YYYY-MM-DD`.
    pub released: String,
    pub overview: Option<String>,
    pub backdrop: Option<Url>,
    pub poster: Option<Url>,
    /// Among [`PersonProfile::roles`].
    pub roles: Vec<String>,
}

impl PersonCredit {
    /// The credit as a card. `person` is named as its director only where they directed it.
    pub fn card(&self, person: &str) -> FilmDetails {
        let had = |role: &str| self.roles.iter().any(|had| had == role);
        let named = |role: &str| {
            had(role)
                .then(|| person.to_owned())
                .into_iter()
                .collect::<Vec<_>>()
        };
        FilmDetails {
            id: format!("tmdb:{}", self.tmdb_id),
            kind: self.kind,
            episodes: vec![],
            name: self.title.clone(),
            original_name: None,
            release_info: self.released.get(..4).map(str::to_owned),
            released: Some(self.released.clone()),
            runtime: None,
            genres: vec![],
            description: self.overview.clone(),
            director: named("Director"),
            origin_country: None,
            cast: named("Actor"),
            people: vec![],
            poster: self.poster.clone(),
            background: self.backdrop.clone(),
            logo: None,
            imdb_rating: None,
            links: vec![],
        }
    }
}

/// Someone a search found.
#[derive(Clone, Debug, PartialEq)]
pub struct FoundPerson {
    pub name: String,
    /// What they are best known as.
    pub role: Option<&'static str>,
    pub photo: Option<Url>,
    /// Whether the answer spoke of photos at all; an older one kept by the invite service
    /// doesn't, and then `photo` says nothing.
    pub described: bool,
}

/// The first page of a search for people, best known first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FoundPeople {
    pub people: Vec<FoundPerson>,
    /// There are more than these.
    pub more: bool,
}

impl TmdbClient {
    /// Everyone whose name matches `query`, as many as one answer holds.
    pub async fn people(&self, access: &TmdbAccess, query: &str) -> Result<FoundPeople, TmdbError> {
        let query: String = query.trim().chars().take(NAME).collect();
        if fold_name(&query).is_empty() {
            return Ok(FoundPeople::default());
        }
        let asked = [("query", query.as_str()), ("include_adult", "false")];
        let found = self.get(access, "/search/person", &asked).await?;
        Ok(people_from(&found))
    }

    /// The person called `name`; `None` when TMDB knows nobody by exactly that name.
    pub async fn person(
        &self,
        access: &TmdbAccess,
        name: &str,
    ) -> Result<Option<PersonProfile>, TmdbError> {
        let name: String = name.trim().chars().take(NAME).collect();
        if fold_name(&name).is_empty() {
            return Err(TmdbError::Invalid);
        }
        let found = self
            .get(
                access,
                "/search/person",
                &[("query", name.as_str()), ("include_adult", "false")],
            )
            .await?;
        let Some(id) = person_id(&found, &name) else {
            return Ok(None);
        };
        let details = self
            .get(
                access,
                &format!("/person/{id}"),
                &[
                    ("language", "en-US"),
                    ("append_to_response", "combined_credits"),
                ],
            )
            .await?;
        Ok(profile_from(&details, &crate::addons::today()))
    }

    /// The IMDb id of a TMDB title, which more addons know it by.
    pub async fn imdb_id(
        &self,
        access: &TmdbAccess,
        kind: Kind,
        tmdb_id: u64,
    ) -> Result<Option<String>, TmdbError> {
        let path = if kind == Kind::Movie { "movie" } else { "tv" };
        let ids = self
            .get(access, &format!("/{path}/{tmdb_id}/external_ids"), &[])
            .await?;
        Ok(ids["imdb_id"]
            .as_str()
            .filter(|id| is_imdb(id))
            .map(str::to_owned))
    }
}

fn people_from(found: &Value) -> FoundPeople {
    let mut names = std::collections::HashSet::new();
    let results = found["results"].as_array().into_iter().flatten();
    let people = results
        .filter(|person| person["adult"].as_bool() != Some(true))
        .filter_map(|person| {
            let name = super::text(&person["name"])?;
            // A person's page is found by name, so namesakes would all open the same one.
            names.insert(fold_name(&name)).then(|| FoundPerson {
                role: person["known_for_department"].as_str().and_then(known_as),
                photo: image(&person["profile_path"]).and_then(|url| url.parse().ok()),
                described: person.get("profile_path").is_some(),
                name,
            })
        })
        .collect();
    FoundPeople {
        people,
        more: found["total_pages"].as_u64().is_some_and(|pages| pages > 1),
    }
}

/// What someone best known for work in `department` is called.
fn known_as(department: &str) -> Option<&'static str> {
    Some(match department {
        "Acting" => "Actor",
        "Directing" => "Director",
        "Writing" => "Screenwriter",
        "Production" => "Producer",
        "Camera" => "Cinematographer",
        "Editing" => "Editor",
        "Sound" => "Composer",
        _ => return None,
    })
}

/// The first result by that name; TMDB lists the best known first.
fn person_id(found: &Value, name: &str) -> Option<u64> {
    let wanted = fold_name(name);
    found["results"]
        .as_array()?
        .iter()
        .filter(|person| person["adult"].as_bool() != Some(true))
        .find(|person| {
            ["name", "original_name"].iter().any(|field| {
                person[*field]
                    .as_str()
                    .is_some_and(|name| fold_name(name) == wanted)
            })
        })?["id"]
        .as_u64()
}

/// Which of the roles we name a crew job is.
fn role(job: &str) -> Option<&'static str> {
    match job {
        "Director" | "Co-Director" | "Series Director" => Some("Director"),
        "Screenplay" | "Writer" | "Co-Writer" | "Teleplay" => Some("Screenwriter"),
        "Producer" | "Executive Producer" | "Co-Producer" => Some("Producer"),
        "Original Music Composer" | "Music" => Some("Composer"),
        "Director of Photography" | "Cinematography" => Some("Cinematographer"),
        "Editor" => Some("Editor"),
        _ => None,
    }
}

/// Whether a cast credit is someone appearing as themselves: talk shows, archive footage.
fn as_themselves(credit: &Value) -> bool {
    let character = credit["character"].as_str().unwrap_or_default();
    ["Self", "Himself", "Herself", "Themselves", "Themself"]
        .iter()
        .any(|word| character.starts_with(word))
}

/// The page of the `person/{id}` response; films that are not out by `today` are left off.
pub fn profile_from(details: &Value, today: &str) -> Option<PersonProfile> {
    let name = text(&details["name"])?;
    let listed = |part: &str| {
        details["combined_credits"][part]
            .as_array()
            .into_iter()
            .flatten()
            .take(2000)
    };
    let cast = listed("cast")
        .filter(|credit| !as_themselves(credit))
        .map(|credit| (credit, "Actor"));
    let crew = listed("crew").filter_map(|credit| Some((credit, role(credit["job"].as_str()?)?)));
    let mut films: Vec<(u64, PersonCredit)> = vec![];
    let mut places: HashMap<(u64, Kind), usize> = HashMap::new();
    let mut counts: Vec<(&str, usize)> = vec![];
    for (credit, role) in crew.chain(cast) {
        let Some((votes, film)) = credit_from(credit, today) else {
            continue;
        };
        let place = *places.entry((film.tmdb_id, film.kind)).or_insert_with(|| {
            films.push((votes, film));
            films.len() - 1
        });
        let roles = &mut films[place].1.roles;
        if !roles.iter().any(|had| had == role) {
            roles.push(role.into());
            match counts.iter_mut().find(|(counted, _)| *counted == role) {
                Some((_, count)) => *count += 1,
                None => counts.push((role, 1)),
            }
        }
    }
    let known_for = match details["known_for_department"].as_str() {
        Some("Directing") => "Director",
        Some("Writing") => "Screenwriter",
        Some("Production") => "Producer",
        Some("Acting") => "Actor",
        Some("Sound") => "Composer",
        Some("Camera") => "Cinematographer",
        Some("Editing") => "Editor",
        _ => "",
    };
    counts.sort_by_key(|(role, count)| (*role != known_for, std::cmp::Reverse(*count)));
    films.sort_by_key(|(votes, _)| std::cmp::Reverse(*votes));
    films.truncate(CREDITS);
    Some(PersonProfile {
        name,
        portrait: image(&details["profile_path"]).and_then(|url| url.parse().ok()),
        roles: counts.into_iter().map(|(role, _)| role.into()).collect(),
        biography: paragraph(&details["biography"], BIOGRAPHY),
        credits: films.into_iter().map(|(_, film)| film).collect(),
    })
}

fn credit_from(credit: &Value, today: &str) -> Option<(u64, PersonCredit)> {
    if credit["adult"].as_bool() == Some(true) {
        return None;
    }
    let (kind, title, date) = match credit["media_type"].as_str()? {
        "movie" => (Kind::Movie, "title", "release_date"),
        "tv" => (Kind::Series, "name", "first_air_date"),
        _ => return None,
    };
    let released = text(&credit[date])
        .filter(|date| chrono::NaiveDate::parse_from_str(date, "%F").is_ok())
        .filter(|date| date.as_str() <= today)?;
    let picture = |path: &str| image(&credit[path])?.parse().ok();
    Some((
        credit["vote_count"].as_u64().unwrap_or(0),
        PersonCredit {
            tmdb_id: credit["id"].as_u64()?,
            kind,
            title: text(&credit[title])?,
            released,
            overview: paragraph(&credit["overview"], OVERVIEW),
            backdrop: picture("backdrop_path"),
            poster: picture("poster_path"),
            roles: vec![],
        },
    ))
}

/// Running text without control characters, line breaks as spaces, cut at a word.
fn paragraph(value: &Value, limit: usize) -> Option<String> {
    let whole = value
        .as_str()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut kept: String = whole
        .chars()
        .filter(|c| !c.is_control())
        .take(limit)
        .collect();
    if whole.chars().count() > limit {
        if let Some(end) = kept.rfind(' ') {
            kept.truncate(end);
        }
        kept.push('…');
    }
    (!kept.is_empty()).then_some(kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn wenders() -> Value {
        json!({
            "id": 2303, "name": "Wim Wenders", "known_for_department": "Directing",
            "profile_path": "/w.jpg", "biography": "A German\n\nfilmmaker.",
            "combined_credits": {
                "cast": [
                    {"id": 9, "media_type": "tv", "name": "A Talk Show", "character": "Self - Guest",
                     "first_air_date": "2001-01-01", "vote_count": 900},
                    {"id": 1, "media_type": "movie", "title": "Paris, Texas", "character": "Man",
                     "release_date": "1984-08-22", "vote_count": 1000},
                ],
                "crew": [
                    {"id": 2, "media_type": "movie", "title": "Perfect Days", "job": "Director",
                     "release_date": "2023-11-10", "vote_count": 1500, "backdrop_path": "/p.jpg"},
                    {"id": 2, "media_type": "movie", "title": "Perfect Days", "job": "Writer",
                     "release_date": "2023-11-10", "vote_count": 1500},
                    {"id": 1, "media_type": "movie", "title": "Paris, Texas", "job": "Director",
                     "release_date": "1984-08-22", "vote_count": 1000},
                    {"id": 3, "media_type": "movie", "title": "Someday", "job": "Director",
                     "release_date": "2999-01-01"},
                    {"id": 4, "media_type": "movie", "title": "Undated", "job": "Director",
                     "release_date": ""},
                    {"id": 5, "media_type": "movie", "title": "Thanked", "job": "Thanks",
                     "release_date": "2000-01-01"},
                ],
            },
        })
    }

    #[test]
    fn a_profile_joins_roles_and_keeps_released_work() {
        let person = profile_from(&wenders(), "2026-01-01").unwrap();
        assert_eq!(person.roles, ["Director", "Screenwriter", "Actor"]);
        assert_eq!(person.biography.as_deref(), Some("A German filmmaker."));
        assert_eq!(
            person.portrait.unwrap().as_str(),
            "https://image.tmdb.org/t/p/original/w.jpg"
        );
        let films = person
            .credits
            .iter()
            .map(|film| (film.title.as_str(), film.roles.join(",")))
            .collect::<Vec<_>>();
        assert_eq!(
            films,
            [
                ("Perfect Days", "Director,Screenwriter".into()),
                ("Paris, Texas", "Director,Actor".into())
            ]
        );
        let card = person.credits[0].card("Wim Wenders");
        assert_eq!(
            (card.id.as_str(), card.release_info.as_deref()),
            ("tmdb:2", Some("2023"))
        );
        assert_eq!(card.director, ["Wim Wenders"]);
        assert!(card.cast.is_empty());
    }

    #[test]
    fn everyone_who_wears_many_hats_is_named_for_each() {
        let film = |id: u64, job: &str| {
            json!({"id": id, "media_type": "movie", "title": format!("Film {id}"), "job": job,
                   "release_date": "2004-12-15", "vote_count": id})
        };
        let details = json!({
            "name": "Clint Eastwood", "known_for_department": "Acting",
            "combined_credits": {
                "cast": [{"id": 1, "media_type": "movie", "title": "Film 1", "character": "Frankie",
                          "release_date": "2004-12-15"}],
                "crew": [film(1, "Director"), film(2, "Director"), film(3, "Director"),
                         film(1, "Producer"), film(2, "Executive Producer"),
                         film(1, "Original Music Composer")],
            },
        });
        let person = profile_from(&details, "2026-01-01").unwrap();
        assert_eq!(person.roles, ["Actor", "Director", "Producer", "Composer"]);
        assert_eq!(person.credits.len(), 3);
    }

    #[test]
    fn only_someone_of_that_name_is_taken() {
        let found = json!({"results": [
            {"id": 1, "name": "Wim Wenders Jr"},
            {"id": 2, "name": "Agnes Varda"},
            {"id": 3, "name": "Bong Joon Ho"},
        ]});
        assert_eq!(person_id(&found, "Agnès Varda"), Some(2));
        assert_eq!(person_id(&found, "Bong Joon-ho"), Some(3));
        assert_eq!(person_id(&found, "Wim Wenders"), None);
        assert_eq!(person_id(&Value::Null, "Wim Wenders"), None);
    }

    #[test]
    fn hostile_details_are_bounded() {
        let mut details = wenders();
        details["biography"] = json!("word ".repeat(2000));
        details["profile_path"] = json!("https://elsewhere.test/a.jpg");
        details["combined_credits"]["crew"] = (0..1500)
            .map(|id| {
                json!({"id": id, "media_type": "movie", "title": "x".repeat(5000),
                       "job": "Director", "release_date": "2000-01-01"})
            })
            .collect();
        let person = profile_from(&details, "2026-01-01").unwrap();
        assert!(person.biography.unwrap().chars().count() <= BIOGRAPHY + 1);
        assert_eq!(person.portrait, None);
        assert_eq!(person.credits.len(), CREDITS);
        assert!(person.credits.iter().all(|film| film.title.len() <= 200));
        assert_eq!(profile_from(&Value::Null, "2026-01-01"), None);
    }

    #[test]
    fn a_search_lists_each_name_once_with_what_they_are_known_for() {
        let found = people_from(&json!({ "total_pages": 3, "results": [
            { "name": "Greta Lee", "known_for_department": "Acting", "profile_path": "/g.jpg" },
            { "name": "Greta  Lee", "known_for_department": "Art", "profile_path": null },
            { "name": "Someone", "adult": true },
            { "name": "Greta Gerwig" },
        ]}));
        assert!(found.more);
        let [lee, gerwig] = &found.people[..] else {
            panic!("{found:?}");
        };
        assert_eq!((lee.role, lee.described), (Some("Actor"), true));
        assert!(lee.photo.as_ref().unwrap().path().ends_with("/g.jpg"));
        assert_eq!((gerwig.role, gerwig.described), (None, false));
    }
}
