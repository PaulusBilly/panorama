//! Which catalogs Explore asks for a filter, and the one list their pages make.
use panorama_core::addons::{CatalogRef, FilmDetails, Genres, Kind, genre_key};
use std::collections::HashSet;

/// One entry of the catalog control: an addon's film and series catalogs of one name.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub label: String,
    /// Films first, then series; one of each at most.
    pub catalogs: Vec<CatalogRef>,
}

/// The catalogs that can answer for `genre` and `kind`, in account order.
pub fn choices(genres: &Genres, genre: Option<&str>, kind: Option<Kind>) -> Vec<Choice> {
    let mut found: Vec<(Choice, &str)> = vec![];
    for offered in &genres.catalogs {
        let catalog = &offered.catalog;
        if !offered.answers(genre) || kind.is_some_and(|kind| kind != catalog.kind) {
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
pub fn interleave(shown: &[FilmDetails], pages: &[Vec<FilmDetails>]) -> Vec<FilmDetails> {
    let id = |film: &FilmDetails| (film.kind, film.id.clone());
    let mut seen = shown.iter().map(id).collect::<HashSet<_>>();
    let longest = pages.iter().map(Vec::len).max().unwrap_or(0);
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
    use panorama_core::addons::GenreCatalog;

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
    fn a_choice_pairs_films_and_series_and_follows_the_filter() {
        let genres = Genres {
            names: vec![],
            catalogs: vec![
                offered("Cinemeta", "Popular", Kind::Movie, &["Drama", "War"]),
                offered("Cinemeta", "Popular", Kind::Series, &["Drama"]),
                offered("Cinemeta", "Featured", Kind::Movie, &[]),
                offered("Other", "Popular", Kind::Movie, &["Drama"]),
            ],
        };
        let shown = |genre, kind| {
            choices(&genres, genre, kind)
                .into_iter()
                .map(|choice| (choice.label, choice.catalogs.len()))
                .collect::<Vec<_>>()
        };
        let named = |label: &str, count| (label.to_owned(), count);
        assert_eq!(
            shown(None, None),
            [
                named("Most popular · Cinemeta", 2),
                named("Featured", 1),
                named("Most popular · Other", 1)
            ]
        );
        assert_eq!(shown(Some("War"), None), [named("Most popular", 1)]);
        assert_eq!(shown(None, Some(Kind::Series)), [named("Most popular", 1)]);
        assert!(shown(Some("Western"), None).is_empty());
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
        let ids = interleave(&[film("b")], &pages)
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
        let all = choices(&genres, None, None);
        let unique = all.iter().map(|c| c.label.as_str()).collect::<HashSet<_>>();
        assert_eq!(unique.len(), all.len());
        assert_eq!(position(&all, &all[1].catalogs), Some(1));
        assert_eq!(position(&all, &all[2].catalogs), Some(2));
        let series = choices(&genres, None, Some(Kind::Series));
        assert_eq!(position(&all, &series[0].catalogs), Some(0));
        let films = choices(&genres, None, Some(Kind::Movie));
        assert_eq!(position(&films, &series[0].catalogs), Some(0), "its films");
    }

    #[test]
    fn no_genre_keeps_every_genre_of_the_kind() {
        let films = crate::fixtures::explore_films();
        let movies = films.iter().filter(|film| film.kind == Kind::Movie).count();
        assert_eq!(of_genre(&films, None, None).len(), films.len());
        assert_eq!(of_genre(&films, None, Some(Kind::Movie)).len(), movies);
    }
}
