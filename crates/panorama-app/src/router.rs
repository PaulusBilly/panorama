//! Pure navigation history and debug route syntax.
use crate::button::Icon;
use panorama_core::addons::Kind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    Search,
    Home,
    Explore,
    Addons,
    Settings,
}

impl Destination {
    /// The single ordered list: sidebar items, focus handles and key bindings derive from it.
    pub const ALL: [Self; 5] = [
        Self::Search,
        Self::Home,
        Self::Explore,
        Self::Addons,
        Self::Settings,
    ];
    /// Accessible name of the sidebar item.
    pub fn label(self) -> &'static str {
        match self {
            Self::Search => "Search",
            Self::Home => "Home",
            Self::Explore => "Explore",
            Self::Addons => "Addons",
            Self::Settings => "Settings",
        }
    }
    pub fn icon(self) -> Icon {
        match self {
            Self::Search => Icon::Search,
            Self::Home => Icon::Home,
            Self::Explore => Icon::Explore,
            Self::Addons => Icon::Addons,
            Self::Settings => Icon::Settings,
        }
    }
    /// The route a fresh visit opens; Search starts empty.
    pub fn route(self) -> Route {
        match self {
            Self::Search => Route::Search {
                query: String::new(),
            },
            Self::Home => Route::Home,
            Self::Explore => Route::Explore {
                tab: ExploreTab::FilmsAndSeries,
                genre: None,
                director: None,
            },
            Self::Addons => Route::Addons,
            Self::Settings => Route::Settings(SettingsTab::Playback),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    Playback,
    Subtitles,
    Controls,
    Storage,
    Diagnostics,
}

/// Explore's two ways in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExploreTab {
    FilmsAndSeries,
    Directors,
}

/// A native destination; identifiers remain opaque.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// The film landing page.
    Home,
    /// Search with an initial query.
    Search {
        /// Initial search text.
        query: String,
    },
    /// Every title the addons list, by genre or by director.
    Explore {
        tab: ExploreTab,
        /// The genre picked, as any addon spells it, or [`Route::SERIES`]; `None` shows all.
        genre: Option<String>,
        /// The director whose films show in place of the directors' portraits.
        director: Option<String>,
    },
    /// Someone's portrait, biography and films.
    Person {
        name: String,
        /// The role they were clicked in, shown until TMDB says what they are known for.
        role: Option<String>,
    },
    /// A film detail page.
    Film {
        /// Opaque film identifier.
        id: String,
        /// The title's own type, which every addon request for it carries.
        kind: Kind,
    },
    /// A festival or award's films by year, from MUBI.
    Festival {
        /// MUBI's event slug, e.g. "cannes".
        slug: String,
        /// The edition shown; `None` opens the newest.
        year: Option<i32>,
    },
    /// The player placeholder.
    Player {
        /// Opaque playback identifier.
        id: String,
    },
    Settings(SettingsTab),
    /// Addon management.
    Addons,
    /// Every design-system component in each of its states. No sidebar item leads here.
    Components,
}

impl Route {
    /// The genre that stands for every series, whatever its genre.
    pub const SERIES: &str = "Series";

    /// Explore, filtered to `genre`.
    pub fn genre(genre: &str) -> Self {
        Self::Explore {
            tab: ExploreTab::FilmsAndSeries,
            genre: Some(genre.into()),
            director: None,
        }
    }

    pub fn person(name: &str, role: &str) -> Self {
        Self::Person {
            name: name.into(),
            role: Some(role.into()),
        }
    }

    /// Parse a screenshot destination without interpreting identifiers.
    pub fn parse(value: &str) -> Result<Self, String> {
        let (name, argument) = value
            .split_once(':')
            .map_or((value, None), |(a, b)| (a, Some(b)));
        match (name, argument) {
            ("home", None) => Ok(Self::Home),
            ("settings", None | Some("playback")) => Ok(Self::Settings(SettingsTab::Playback)),
            ("settings", Some("subtitles")) => Ok(Self::Settings(SettingsTab::Subtitles)),
            ("settings", Some("controls")) => Ok(Self::Settings(SettingsTab::Controls)),
            ("settings", Some("streaming" | "storage")) => Ok(Self::Settings(SettingsTab::Storage)),
            ("settings", Some("diagnostics")) => Ok(Self::Settings(SettingsTab::Diagnostics)),
            ("addons", None) => Ok(Self::Addons),
            ("components", None) => Ok(Self::Components),
            ("search", query) => Ok(Self::Search {
                query: query.unwrap_or_default().into(),
            }),
            ("explore", None) => Ok(Destination::Explore.route()),
            ("explore", Some(filter)) if !filter.is_empty() => Ok(match filter.split_once(':') {
                None if filter == "directors" => Self::Explore {
                    tab: ExploreTab::Directors,
                    genre: None,
                    director: None,
                },
                Some(("directors", name)) => Self::Explore {
                    tab: ExploreTab::Directors,
                    genre: None,
                    director: Some(decoded(name)?),
                },
                _ => Self::genre(&decoded(filter)?),
            }),
            ("person", Some(name)) => Ok(Self::Person {
                name: decoded(name)?,
                role: None,
            }),
            ("film", Some(id)) if !id.is_empty() => Ok(Self::Film {
                id: id.into(),
                kind: Kind::Movie,
            }),
            ("series", Some(id)) if !id.is_empty() => Ok(Self::Film {
                id: id.into(),
                kind: Kind::Series,
            }),
            ("anime", Some(id)) if !id.is_empty() => Ok(Self::Film {
                id: id.into(),
                kind: Kind::Anime,
            }),
            ("library", Some(id)) if !id.is_empty() => Ok(Self::Film {
                id: id.into(),
                kind: Kind::Library,
            }),
            ("other", Some(id)) if !id.is_empty() => Ok(Self::Film {
                id: id.into(),
                kind: Kind::Other,
            }),
            ("player", Some(id)) if !id.is_empty() => Ok(Self::Player { id: id.into() }),
            ("festival", Some(event)) => {
                let (slug, year) = match event.split_once(':') {
                    Some((slug, year)) => (
                        slug,
                        Some(year.parse().map_err(|_| format!("Invalid year: {year}"))?),
                    ),
                    None => (event, None),
                };
                if slug.is_empty() {
                    return Err(format!("Invalid screenshot route: {value}"));
                }
                Ok(Self::Festival {
                    slug: slug.into(),
                    year,
                })
            }
            _ => Err(format!("Invalid screenshot route: {value}")),
        }
    }
    /// The sidebar item this route highlights; Film, Person, Festival and Player highlight nothing.
    pub fn destination(&self) -> Option<Destination> {
        match self {
            Self::Home => Some(Destination::Home),
            Self::Search { .. } => Some(Destination::Search),
            Self::Addons => Some(Destination::Addons),
            Self::Settings(_) => Some(Destination::Settings),
            Self::Explore { .. } => Some(Destination::Explore),
            Self::Film { .. }
            | Self::Person { .. }
            | Self::Festival { .. }
            | Self::Player { .. }
            | Self::Components => None,
        }
    }
    /// The browsing routes draw the sidebar; the film page and the player are full bleed
    /// and leave through their back buttons.
    pub fn has_sidebar(&self) -> bool {
        !matches!(self, Self::Film { .. } | Self::Player { .. })
    }
}

/// A name from a debug route, with `%20` and the like read as the characters they stand for.
fn decoded(value: &str) -> Result<String, String> {
    let kept = value.replace('+', "%2B").replace('&', "%26");
    url::form_urlencoded::parse(format!("v={kept}").as_bytes())
        .next()
        .map(|(_, name)| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| format!("Invalid name: {value}"))
}

/// A bounded browser history with stable identities for view caching.
#[derive(Clone, Debug)]
pub struct History {
    entries: Vec<(u64, Route)>,
    cursor: usize,
    next_id: u64,
}

impl History {
    /// Start with one destination.
    pub fn new(route: Route) -> Self {
        Self {
            entries: vec![(0, route)],
            cursor: 0,
            next_id: 1,
        }
    }
    /// Read the active route.
    pub fn current(&self) -> &Route {
        &self.entries[self.cursor].1
    }
    /// Read the active entry's stable identity.
    pub fn current_id(&self) -> u64 {
        self.entries[self.cursor].0
    }
    /// The route Back returns to.
    pub fn previous(&self) -> Option<&Route> {
        self.cursor.checked_sub(1).map(|at| &self.entries[at].1)
    }
    /// Whether backward navigation is possible.
    pub fn can_back(&self) -> bool {
        self.cursor > 0
    }
    /// Whether forward navigation is possible.
    pub fn can_forward(&self) -> bool {
        self.cursor + 1 < self.entries.len()
    }
    /// Push a distinct route, discarding forward entries and capping at 100.
    pub fn push(&mut self, route: Route) -> bool {
        if self.current() == &route {
            return false;
        }
        self.entries.truncate(self.cursor + 1);
        self.entries.push((self.next_id, route));
        self.next_id += 1;
        if self.entries.len() > 100 {
            self.entries.remove(0);
        }
        self.cursor = self.entries.len() - 1;
        true
    }
    /// Push `to` unless the current route already belongs to it, so a repeated sidebar
    /// selection never adds a history entry.
    pub fn go(&mut self, to: Destination) -> bool {
        self.current().destination() != Some(to) && self.push(to.route())
    }
    /// Replace the active route, giving the replacement a fresh identity.
    pub fn replace(&mut self, route: Route) -> bool {
        if self.current() == &route {
            return false;
        }
        self.entries[self.cursor] = (self.next_id, route);
        self.next_id += 1;
        true
    }
    /// Leave the active entry for `route`: step back when the entry before it is already
    /// `route`, dropping the one left, or else replace the active entry with it.
    pub fn leave_for(&mut self, route: Route) -> bool {
        if self.cursor > 0 && self.entries[self.cursor - 1].1 == route {
            self.entries.truncate(self.cursor);
            self.cursor -= 1;
            return true;
        }
        self.replace(route)
    }
    /// Rewrite entry `id`'s route without changing its identity, so its view is kept.
    pub fn retitle(&mut self, id: u64, route: Route) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.0 == id) {
            entry.1 = route;
        }
    }
    /// Move backward if possible.
    pub fn back(&mut self) -> bool {
        if !self.can_back() {
            return false;
        }
        self.cursor -= 1;
        true
    }
    /// Move forward if possible.
    pub fn forward(&mut self) -> bool {
        if !self.can_forward() {
            return false;
        }
        self.cursor += 1;
        true
    }
    /// Test whether a cached entry still belongs to history.
    pub fn contains(&self, id: u64) -> bool {
        self.entries.iter().any(|entry| entry.0 == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_and_replace() {
        let mut history = History::new(Route::Home);
        assert!(!history.back());
        assert!(!history.forward());
        assert!(history.push(Route::Addons));
        let id = history.current_id();
        assert!(!history.push(Route::Addons));
        assert_eq!(history.current_id(), id);
        assert!(history.back());
        assert!(history.can_forward());
        assert!(history.forward());
        assert!(history.replace(Route::Film {
            id: "a:b".into(),
            kind: Kind::Movie
        }));
        assert!(!history.contains(id));
        assert!(!history.replace(history.current().clone()));
        assert!(history.back());
        assert_eq!(history.current(), &Route::Home);
        assert!(history.forward());
        assert_eq!(
            history.current(),
            &Route::Film {
                id: "a:b".into(),
                kind: Kind::Movie
            }
        );
    }

    #[test]
    fn leaving_the_player_never_stacks_two_film_pages() {
        let film = Route::Film {
            id: "a:b".into(),
            kind: Kind::Movie,
        };
        let player = Route::Player { id: "a:b".into() };
        // Played from the film page: closing returns to that same entry, one back from Home.
        let mut history = History::new(Route::Home);
        history.push(film.clone());
        let id = history.current_id();
        history.push(player.clone());
        assert!(history.leave_for(film.clone()));
        assert_eq!(history.current_id(), id);
        assert!(!history.can_forward());
        assert!(history.back());
        assert_eq!(history.current(), &Route::Home);
        // Played straight from Home: the player took the film page's place, so closing
        // shows the film once and one back reaches Home.
        let mut history = History::new(Route::Home);
        history.push(player);
        assert!(history.leave_for(film.clone()));
        assert_eq!(history.current(), &film);
        assert!(history.back());
        assert_eq!(history.current(), &Route::Home);
    }

    #[test]
    fn truncation_and_noop_preserve_forward() {
        let mut history = History::new(Route::Home);
        history.push(Route::Addons);
        history.back();
        assert!(!history.push(Route::Home));
        assert!(history.can_forward());
        history.push(Route::Search { query: "x".into() });
        assert!(!history.can_forward());
        assert_eq!(history.entries.len(), 2);
    }

    #[test]
    fn drops_oldest_at_cap() {
        let mut history = History::new(Route::Home);
        for i in 0..150 {
            history.push(Route::Film {
                id: i.to_string(),
                kind: Kind::Movie,
            });
        }
        assert_eq!(history.entries.len(), 100);
        for _ in 0..99 {
            assert!(history.back());
        }
        assert!(!history.back());
        assert_eq!(
            history.current(),
            &Route::Film {
                id: "50".into(),
                kind: Kind::Movie
            }
        );
    }

    #[test]
    fn destinations_round_trip() {
        for destination in Destination::ALL {
            assert_eq!(destination.route().destination(), Some(destination));
            assert!(destination.route().has_sidebar());
        }
        assert_eq!(
            Destination::Search.route(),
            Route::Search {
                query: String::new()
            }
        );
        let film = Route::Film {
            id: "a:b".into(),
            kind: Kind::Movie,
        };
        assert_eq!(film.destination(), None);
        assert!(!film.has_sidebar());
        let player = Route::Player { id: "a:b".into() };
        assert_eq!(player.destination(), None);
        assert!(!player.has_sidebar());
    }

    #[test]
    fn explore_and_person_routes_parse() {
        let explore = |tab, genre: Option<&str>, director: Option<&str>| Route::Explore {
            tab,
            genre: genre.map(Into::into),
            director: director.map(Into::into),
        };
        use ExploreTab::{Directors, FilmsAndSeries};
        for (text, route) in [
            ("explore", explore(FilmsAndSeries, None, None)),
            (
                "explore:drama",
                explore(FilmsAndSeries, Some("drama"), None),
            ),
            (
                "explore:Sci-Fi%20&%20Fantasy",
                explore(FilmsAndSeries, Some("Sci-Fi & Fantasy"), None),
            ),
            ("explore:directors", explore(Directors, None, None)),
            (
                "explore:directors:Wim%20Wenders",
                explore(Directors, None, Some("Wim Wenders")),
            ),
        ] {
            assert_eq!(Route::parse(text), Ok(route.clone()), "{text}");
            assert_eq!(route.destination(), Some(Destination::Explore));
        }
        let person = Route::Person {
            name: "Agnès Varda".into(),
            role: None,
        };
        assert_eq!(
            Route::parse("person:Agn%C3%A8s%20Varda"),
            Ok(person.clone())
        );
        assert_eq!(person.destination(), None);
        assert!(person.has_sidebar());
        for bad in [
            "person",
            "person:",
            "person:%20",
            "explore:",
            "explore:directors:",
        ] {
            assert!(Route::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn go_never_duplicates_the_current_destination() {
        let mut history = History::new(Route::Search { query: "x".into() });
        assert!(!history.go(Destination::Search));
        assert_eq!(history.entries.len(), 1);
        assert!(history.go(Destination::Home));
        assert!(!history.go(Destination::Home));
        assert!(history.go(Destination::Addons));
        assert_eq!(history.entries.len(), 3);
        history.push(Route::Film {
            id: "a:b".into(),
            kind: Kind::Movie,
        });
        assert!(history.go(Destination::Home));
        assert_eq!(history.entries.len(), 5);
        assert!(history.back());
        assert_eq!(
            history.current(),
            &Route::Film {
                id: "a:b".into(),
                kind: Kind::Movie
            }
        );
    }

    #[test]
    fn retitle_keeps_identity() {
        let mut history = History::new(Route::Search {
            query: String::new(),
        });
        let id = history.current_id();
        history.retitle(id, Route::Search { query: "x".into() });
        assert_eq!(history.current_id(), id);
        assert_eq!(history.current(), &Route::Search { query: "x".into() });
    }

    #[test]
    fn settings_routes_keep_the_same_sidebar_destination() {
        for tab in [
            "settings",
            "settings:playback",
            "settings:subtitles",
            "settings:controls",
            "settings:streaming",
            "settings:storage",
            "settings:diagnostics",
        ] {
            assert_eq!(
                Route::parse(tab).unwrap().destination(),
                Some(Destination::Settings)
            );
        }
        assert!(Route::parse("settings:unknown").is_err());
    }

    #[test]
    fn screenshot_routes() {
        for value in [
            "home",
            "search",
            "search:",
            "search:a:b",
            "film:a:b",
            "player:a:b",
            "addons",
        ] {
            assert!(Route::parse(value).is_ok(), "{value}");
        }
        assert_eq!(Route::parse("components"), Ok(Route::Components));
        assert_eq!(Route::Components.destination(), None);
        assert!(Route::Components.has_sidebar());
        assert_eq!(
            Route::parse("film:a:b"),
            Ok(Route::Film {
                id: "a:b".into(),
                kind: Kind::Movie
            })
        );
        assert_eq!(
            Route::parse("festival:cannes"),
            Ok(Route::Festival {
                slug: "cannes".into(),
                year: None
            })
        );
        assert_eq!(
            Route::parse("festival:tribeca:2019"),
            Ok(Route::Festival {
                slug: "tribeca".into(),
                year: Some(2019)
            })
        );
        for value in [
            "",
            "Home",
            "home:x",
            "addons:",
            "film",
            "film:",
            "player:",
            "unknown",
            "festival",
            "festival:",
            "festival:cannes:x",
        ] {
            assert!(Route::parse(value).is_err(), "{value}");
        }
    }
}
