//! Which catalogs Explore asks for a filter, and the one list their pages make.
use panorama_core::addons::{CatalogRef, FilmDetails, GenreCatalog, Genres, Kind, genre_key};
use std::collections::HashSet;

/// One entry of the catalog control: an addon's film and series catalogs of one name.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub label: String,
    /// Films first, then series; one of each at most.
    pub catalogs: Vec<CatalogRef>,
}

/// What the grid is narrowed to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    pub genre: Option<String>,
    pub kind: Option<Kind>,
}

/// Every catalog to pick from, in account order. The list is the same whatever the filter, so a
/// catalog never comes and goes; one that only answers for something no pill offers, such as a
/// year, is left off.
pub fn choices(genres: &Genres) -> Vec<Choice> {
    let mut found: Vec<(Choice, &str)> = vec![];
    for offered in &genres.catalogs {
        let catalog = &offered.catalog;
        if !offered.unfiltered && first_genre(genres, offered).is_none() {
            continue;
        }
        let paired = found.iter_mut().find(|(choice, _)| {
            choice.catalogs.iter().all(|had| {
                had.addon == catalog.addon && had.name == catalog.name && had.kind != catalog.kind
            })
        });
        match paired {
            Some((choice, _)) => {
                choice.catalogs.push(catalog.clone());
                choice
                    .catalogs
                    .sort_by_key(|catalog| catalog.kind != Kind::Movie);
            }
            None => found.push((
                Choice {
                    label: label(&catalog.name),
                    catalogs: vec![catalog.clone()],
                },
                &offered.addon_name,
            )),
        }
    }
    // Two addons with a catalog of one name are told apart by the addon, and any remaining
    // duplicates get the next unused number.
    let labels = found
        .iter()
        .map(|(choice, _)| choice.label.clone())
        .collect::<Vec<_>>();
    let mut used = HashSet::new();
    found
        .into_iter()
        .map(|(mut choice, addon)| {
            if labels.iter().filter(|had| **had == choice.label).count() > 1 {
                choice.label = format!("{} · {addon}", choice.label);
            }
            if !used.insert(choice.label.clone()) {
                let base = choice.label;
                let mut nth = 2usize;
                loop {
                    let candidate = format!("{base} ({nth})");
                    if used.insert(candidate.clone()) {
                        choice.label = candidate;
                        break;
                    }
                    nth += 1;
                }
            }
            choice
        })
        .collect()
}

/// The first genre on offer that `catalog` answers for.
fn first_genre<'a>(genres: &'a Genres, catalog: &GenreCatalog) -> Option<&'a String> {
    genres.names.iter().find(|name| catalog.answers(Some(name)))
}

/// What of `choice` can answer for `filter`.
pub fn answering(genres: &Genres, choice: &Choice, filter: &Filter) -> Vec<CatalogRef> {
    choice
        .catalogs
        .iter()
        .filter(|catalog| filter.kind.is_none_or(|kind| kind == catalog.kind))
        .filter(|catalog| {
            genres.catalogs.iter().any(|offered| {
                offered.catalog == **catalog && offered.answers(filter.genre.as_deref())
            })
        })
        .cloned()
        .collect()
}

/// The choice in force: the one `picked` while it can answer for `filter`, else the first that
/// can.
pub fn in_force(
    genres: &Genres,
    choices: &[Choice],
    picked: &[CatalogRef],
    filter: &Filter,
) -> Option<usize> {
    let answers = |at: &usize| !answering(genres, &choices[*at], filter).is_empty();
    position(choices, picked)
        .filter(answers)
        .or_else(|| (0..choices.len()).find(answers))
}

/// `filter` with as little dropped as lets `choice` answer: its genre goes first, then its
/// kind. A choice that needs a genre gets the first it knows.
pub fn fitting(genres: &Genres, choice: &Choice, filter: &Filter) -> Filter {
    let Filter { genre, kind } = filter.clone();
    let needed = genres
        .catalogs
        .iter()
        .find(|offered| choice.catalogs.contains(&offered.catalog))
        .and_then(|offered| first_genre(genres, offered))
        .cloned();
    [
        (genre.clone(), kind),
        (None, kind),
        (genre, None),
        (None, None),
        (needed.clone(), kind),
        (needed, None),
    ]
    .into_iter()
    .map(|(genre, kind)| Filter { genre, kind })
    .find(|filter| !answering(genres, choice, filter).is_empty())
    .unwrap_or_default()
}

/// Where the `picked` catalogs are among `choices`: the same catalog, else its other kind.
pub fn position(choices: &[Choice], picked: &[CatalogRef]) -> Option<usize> {
    let find = |same: fn(&CatalogRef, &CatalogRef) -> bool| {
        choices.iter().position(|choice| {
            choice
                .catalogs
                .iter()
                .any(|had| picked.iter().any(|picked| same(had, picked)))
        })
    };
    find(|a, b| a.addon == b.addon && a.catalog_id == b.catalog_id && a.kind == b.kind)
        .or_else(|| find(|a, b| a.addon == b.addon && a.catalog_id == b.catalog_id))
}

/// Cinemeta's "Popular" and "Top" say what they sort by.
fn label(name: &str) -> String {
    let name = crate::addons_screen::model::display_text(name, 60);
    match name.to_lowercase().as_str() {
        "popular" | "top" => "Most popular".into(),
        _ => name,
    }
}

/// The pages in turn, a film from each, without anything already `shown`.
pub fn interleave(shown: &[FilmDetails], pages: &[&Vec<FilmDetails>]) -> Vec<FilmDetails> {
    let id = |film: &FilmDetails| (film.kind, film.id.clone());
    let mut seen = shown.iter().map(id).collect::<HashSet<_>>();
    let longest = pages.iter().map(|page| page.len()).max().unwrap_or(0);
    (0..longest)
        .flat_map(|index| pages.iter().filter_map(move |page| page.get(index)))
        .filter(|film| !film.name.trim().is_empty() && seen.insert(id(film)))
        .cloned()
        .collect()
}

/// The films of a genre no catalog filters by, out of the ones already here.
pub fn of_genre(
    films: &[FilmDetails],
    genre: Option<&str>,
    kind: Option<Kind>,
) -> Vec<FilmDetails> {
    let wanted = genre.map(genre_key);
    films
        .iter()
        .filter(|film| kind.is_none_or(|kind| kind == film.kind))
        .filter(|film| {
            wanted
                .as_ref()
                .is_none_or(|wanted| film.genres.iter().any(|genre| genre_key(genre) == *wanted))
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(addon: &str, name: &str, kind: Kind, genres: &[&str]) -> GenreCatalog {
        GenreCatalog {
            catalog: CatalogRef {
                addon: serde_json::from_value(format!("{addon}#1").into()).unwrap(),
                catalog_id: name.to_lowercase(),
                name: name.into(),
                kind,
            },
            addon_name: addon.into(),
            genres: genres.iter().map(|genre| (*genre).into()).collect(),
            unfiltered: true,
        }
    }

    #[test]
    fn a_choice_pairs_films_and_series_whatever_the_filter() {
        let mut by_year = offered("Cinemeta", "New", Kind::Movie, &["2024", "2023"]);
        by_year.unfiltered = false;
        let mut by_genre = offered("Other", "Top rated", Kind::Movie, &["War"]);
        by_genre.unfiltered = false;
        let genres = Genres {
            names: vec!["Drama".into(), "War".into()],
            catalogs: vec![
                offered("Cinemeta", "Popular", Kind::Movie, &["Drama", "War"]),
                offered("Cinemeta", "Popular", Kind::Series, &["Drama"]),
                offered("Cinemeta", "Featured", Kind::Movie, &[]),
                offered("Other", "Popular", Kind::Movie, &["Drama"]),
                by_year,
                by_genre,
            ],
        };
        let all = choices(&genres);
        let shown = all
            .iter()
            .map(|choice| (choice.label.as_str(), choice.catalogs.len()))
            .collect::<Vec<_>>();
        assert_eq!(
            shown,
            [
                ("Most popular · Cinemeta", 2),
                ("Featured", 1),
                ("Most popular · Other", 1),
                ("Top rated", 1)
            ],
            "years are no genre, so New is left off"
        );
        let filter = |genre: Option<&str>, kind| Filter {
            genre: genre.map(Into::into),
            kind,
        };
        let force = |at: usize, filter| in_force(&genres, &all, &all[at].catalogs, &filter);
        assert_eq!(force(1, filter(None, None)), Some(1));
        assert_eq!(force(1, filter(Some("War"), None)), Some(0), "the first");
        assert_eq!(force(2, filter(None, Some(Kind::Series))), Some(0));
        assert_eq!(force(0, filter(Some("Western"), None)), None);
        let war = filter(Some("War"), None);
        assert_eq!(answering(&genres, &all[0], &war).len(), 1, "its films only");

        let picked = |at: usize, had| fitting(&genres, &all[at], &had);
        let war_films = || filter(Some("War"), Some(Kind::Movie));
        assert_eq!(picked(0, war_films()), war_films());
        assert_eq!(picked(1, war_films()), filter(None, Some(Kind::Movie)));
        assert_eq!(
            picked(1, filter(None, Some(Kind::Series))),
            filter(None, None)
        );
        assert_eq!(
            picked(3, filter(Some("Drama"), None)),
            filter(Some("War"), None),
            "it needs one"
        );
    }

    #[test]
    fn pages_interleave_without_repeats() {
        let film = |id: &str| FilmDetails {
            id: id.into(),
            ..crate::fixtures::films().remove(0)
        };
        let pages = [
            vec![film("a"), film("b"), film("c")],
            vec![film("x"), film("a")],
        ];
        let ids = interleave(&[film("b")], &pages.iter().collect::<Vec<_>>())
            .into_iter()
            .map(|film| film.id)
            .collect::<Vec<_>>();
        assert_eq!(ids, ["a", "x", "c"]);
    }

    #[test]
    fn catalogs_of_one_name_are_picked_apart() {
        let mut twin = offered("Addon", "Popular", Kind::Movie, &[]);
        twin.catalog.catalog_id = "other".into();
        let mut colliding = offered("Addon", "Most popular · Addon (2)", Kind::Movie, &[]);
        colliding.catalog.catalog_id = "third".into();
        let genres = Genres {
            names: vec![],
            catalogs: vec![
                offered("Addon", "Popular", Kind::Movie, &[]),
                twin,
                colliding,
                offered("Addon", "Popular", Kind::Series, &[]),
            ],
        };
        let all = choices(&genres);
        let unique = all.iter().map(|c| c.label.as_str()).collect::<HashSet<_>>();
        assert_eq!(unique.len(), all.len());
        assert_eq!(position(&all, &all[1].catalogs), Some(1));
        assert_eq!(position(&all, &all[2].catalogs), Some(2));
        let kind = |kind| Filter {
            genre: None,
            kind: Some(kind),
        };
        let series = answering(&genres, &all[0], &kind(Kind::Series));
        assert_eq!(series.len(), 1);
        assert_eq!(position(&all, &series), Some(0));
    }

    #[test]
    fn no_genre_keeps_every_genre_of_the_kind() {
        let films = crate::fixtures::explore_films();
        let movies = films.iter().filter(|film| film.kind == Kind::Movie).count();
        assert_eq!(of_genre(&films, None, None).len(), films.len());
        assert_eq!(of_genre(&films, None, Some(Kind::Movie)).len(), movies);
    }
}
