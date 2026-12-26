use panorama_core::mdblist::Scores;
use panorama_core::{
    addons::{
        AddonKey, Episode, FilmDetails, Kind, StreamGroup, StreamSource, StreamState, StreamsEvent,
    },
    stremio::{ContinueItem, FilmMeta, ResumePoint, Standing},
};
use std::sync::Arc;

/// Bundled stills served for `fixture://<name>` image URLs; one is deliberately bright.
pub const STILLS: [(&str, &[u8]); 3] = [
    ("dusk.jpg", include_bytes!("../assets/fixtures/dusk.jpg")),
    ("night.jpg", include_bytes!("../assets/fixtures/night.jpg")),
    (
        "bright.jpg",
        include_bytes!("../assets/fixtures/bright.jpg"),
    ),
];

/// Which still each preview film uses. The catalog pick (tmdb:100) gets the bright one so the
/// signed-out hero exercises the scrims on it. The Continue films (101, 105, 106) differ in
/// title and still, and the bright one lands in the row.
const FILM_STILLS: [usize; 9] = [2, 0, 1, 0, 1, 2, 1, 2, 0];

/// Dev only: `PANORAMA_WORST=1` swaps the demo data for the worst a real party holds.
pub fn worst() -> bool {
    std::env::var_os("PANORAMA_WORST").is_some_and(|value| value == "1")
}

/// Eight people, the most a party holds, each at a limit real names reach: 32 characters,
/// a dedupe suffix, one letter, an emoji first, diacritics, CJK, and no break opportunity.
pub fn worst_party() -> Vec<(&'static str, panorama_core::party::MemberState)> {
    use panorama_core::party::MemberState::*;
    vec![
        ("Aleksandra Wiśniewska-Kowalczyk", Ready),
        ("Jo", Ready),
        ("Bartholomew Fitzgerald-Mont (2)", Loading),
        ("🎬 movie night", Ready),
        ("Nguyễn Thị Thanh Hương", Failed),
        ("MaximilianAlexanderHohenzollern", Buffering),
        ("李小龙", Away),
        ("x", Paused),
    ]
}

/// Dev only: `PANORAMA_BENCH_ART=<dir>` draws fixture films with the artwork
/// `spikes/image-bench --art <dir>` made, through the real disk cache, decoder and resizer.
/// Nothing is downloaded: the addresses don't resolve.
pub fn bench_art() -> Option<std::path::PathBuf> {
    std::env::var_os("PANORAMA_BENCH_ART").map(Into::into)
}

/// Where card `index`'s artwork is cached; there are 96.
pub fn bench_still(index: usize) -> Option<url::Url> {
    url::Url::parse(&format!("https://bench.invalid/{}.jpg", index % 96)).ok()
}

pub fn films() -> Vec<FilmDetails> {
    (0..9)
        .map(|index| FilmDetails {
            id: format!("tmdb:{}", 100 + index),
            kind: Kind::Movie,
            name: if worst() && index == 0 {
                "Dr. Strangelove or: How I Learned to Stop Worrying and Love the Bomb".into()
            } else {
                ["Aftersun", "Perfect Days", "Past Lives"][index % 3].into()
            },
            release_info: Some((2022 + index % 3).to_string()),
            released: None,
            director: vec![["Charlotte Wells", "Wim Wenders", "Celine Song"][index % 3].into()],
            origin_country: (index % 3 == 1).then(|| "Japan".into()),
            original_name: (index % 3 == 1).then(|| "パーフェクト・デイズ".into()),
            runtime: Some("102 min".into()),
            genres: vec!["Drama".into()],
            description: Some("A quiet, observant portrait shaped by memory and time.".into()),
            cast: vec![],
            people: vec![],
            poster: None,
            background: if bench_art().is_some() {
                bench_still(index)
            } else {
                url::Url::parse(&format!("fixture://{}", STILLS[FILM_STILLS[index]].0)).ok()
            },
            logo: None,
            imdb_rating: Some(["7.6", "7.9", "7.8"][index % 3].into()),
            links: vec![],
            episodes: vec![],
        })
        .collect()
}

/// Scores for the preview films; every third has only Rotten Tomatoes'.
pub fn ratings() -> impl Iterator<Item = (crate::ratings::RatingKey, Scores)> {
    films().into_iter().enumerate().map(|(index, film)| {
        let scores = Scores {
            letterboxd: [Some(4.2), None, Some(4.1)][index % 3],
            imdb: None,
            tomatoes: Some(96),
        };
        ((film.kind, film.id), scores)
    })
}

/// What Explore lists in fixture runs: enough directors, genres and shows to fill its grids.
pub fn explore_films() -> Vec<FilmDetails> {
    const LISTED: [(&str, u32, &str, &[&str]); 26] = [
        ("Perfect Days", 2023, "Wim Wenders", &["Drama"]),
        ("Paris, Texas", 1984, "Wim Wenders", &["Drama"]),
        (
            "Wings of Desire",
            1987,
            "Wim Wenders",
            &["Drama", "Fantasy", "Romance"],
        ),
        ("Alice in the Cities", 1974, "Wim Wenders", &["Drama"]),
        (
            "The American Friend",
            1977,
            "Wim Wenders",
            &["Crime", "Thriller"],
        ),
        ("Aftersun", 2022, "Charlotte Wells", &["Drama"]),
        ("Past Lives", 2023, "Celine Song", &["Drama", "Romance"]),
        ("Materialists", 2025, "Celine Song", &["Comedy", "Romance"]),
        ("Cléo from 5 to 7", 1962, "Agnès Varda", &["Drama"]),
        ("Vagabond", 1985, "Agnès Varda", &["Drama", "Mystery"]),
        ("The Gleaners and I", 2000, "Agnès Varda", &["Documentary"]),
        (
            "In the Mood for Love",
            2000,
            "Wong Kar-wai",
            &["Drama", "Romance"],
        ),
        (
            "Chungking Express",
            1994,
            "Wong Kar-wai",
            &["Comedy", "Romance"],
        ),
        (
            "Portrait of a Lady on Fire",
            2019,
            "Céline Sciamma",
            &["Drama", "Romance"],
        ),
        (
            "Petite Maman",
            2021,
            "Céline Sciamma",
            &["Drama", "Fantasy"],
        ),
        ("Drive My Car", 2021, "Ryusuke Hamaguchi", &["Drama"]),
        ("Evil Does Not Exist", 2023, "Ryusuke Hamaguchi", &["Drama"]),
        (
            "The Lives of Others",
            2006,
            "Florian Henckel von Donnersmarck",
            &["Drama", "Thriller"],
        ),
        ("Mustang", 2015, "Deniz Gamze Ergüven", &["Drama"]),
        ("Parasite", 2019, "Bong Joon Ho", &["Comedy", "Thriller"]),
        (
            "Memories of Murder",
            2003,
            "Bong Joon Ho",
            &["Crime", "Mystery"],
        ),
        (
            "Close-Up",
            1990,
            "Abbas Kiarostami",
            &["Documentary", "Crime"],
        ),
        ("Stalker", 1979, "Andrei Tarkovsky", &["Sci-Fi", "Drama"]),
        ("Solaris", 1972, "Andrei Tarkovsky", &["Sci-Fi", "Mystery"]),
        ("The Night Office", 2024, "", &["Drama", "Crime"]),
        ("Signal Hill", 2025, "", &["Sci-Fi", "Mystery"]),
    ];
    let still =
        |index: usize| url::Url::parse(&format!("fixture://{}", STILLS[index * 2 % 5 % 3].0)).ok();
    LISTED
        .iter()
        .enumerate()
        .map(|(index, (name, year, director, genres))| FilmDetails {
            id: format!("tmdb:{}", 300 + index),
            // The shows are the two whose addon names no director, as Cinemeta's don't.
            kind: if director.is_empty() {
                Kind::Series
            } else {
                Kind::Movie
            },
            name: (*name).into(),
            original_name: None,
            origin_country: None,
            release_info: Some(year.to_string()),
            director: (!director.is_empty())
                .then(|| (*director).into())
                .into_iter()
                .collect(),
            genres: genres.iter().map(|genre| (*genre).into()).collect(),
            background: still(index),
            ..films().remove(0)
        })
        .collect()
}

/// The genres and catalogs behind [`explore_films`].
pub fn genres() -> panorama_core::addons::Genres {
    use panorama_core::addons::{CatalogRef, GenreCatalog, Genres};
    let names = [
        "Action",
        "Adventure",
        "Animation",
        "Comedy",
        "Crime",
        "Documentary",
        "Drama",
        "Family",
        "Fantasy",
        "History",
        "Horror",
        "Mystery",
        "Romance",
        "Sci-Fi",
        "Thriller",
        "War",
        "Western",
    ]
    .map(String::from)
    .to_vec();
    let Ok(addon) = serde_json::from_value::<AddonKey>("com.linvo.cinemeta#fixture".into()) else {
        return Genres::default();
    };
    let catalogs = ["Popular", "Featured"]
        .into_iter()
        .flat_map(|name| [(name, Kind::Movie), (name, Kind::Series)])
        .map(|(name, kind)| GenreCatalog {
            catalog: CatalogRef {
                addon: addon.clone(),
                catalog_id: name.to_lowercase(),
                name: name.into(),
                kind,
            },
            addon_name: "Cinemeta".into(),
            genres: names.clone(),
            unfiltered: true,
        })
        .collect();
    Genres { names, catalogs }
}

/// TMDB's page for the few people fixture runs know; the rest show what a run without a key does.
pub fn person(name: &str) -> Option<panorama_core::tmdb::PersonProfile> {
    let (roles, still, biography): (&[&str], _, _) = match name {
        "Wim Wenders" => (
            &["Director", "Screenwriter", "Producer", "Actor"],
            Some(0),
            Some(
                "A central figure of the New German Cinema, Wim Wenders makes films about people \
                 on the move: drifters, angels and strangers who find each other on the road. He \
                 has worked between Germany, the United States and Japan since the 1970s, in \
                 fiction and in documentary, and is a photographer as well as a filmmaker. Born \
                 in Düsseldorf in 1945, he studied medicine and philosophy before painting took \
                 him to Paris and the Cinémathèque française, where he saw a thousand films in a \
                 year. Paris, Texas won the Palme d'Or in 1984 and Wings of Desire the prize for \
                 best director three years later. His documentaries on Pina Bausch, Sebastião \
                 Salgado and the musicians of Havana were each nominated for an Academy Award.",
            ),
        ),
        "Agnès Varda" => (&["Director", "Screenwriter"], Some(1), None),
        "Celine Song" => (&["Director", "Screenwriter"], Some(2), None),
        "Paul Mescal" => (&["Actor"], Some(1), None),
        _ => return None,
    };
    Some(panorama_core::tmdb::PersonProfile {
        name: name.into(),
        portrait: still.and_then(|index: usize| {
            url::Url::parse(&format!("fixture://{}", STILLS[index].0)).ok()
        }),
        roles: roles.iter().map(|role| (*role).into()).collect(),
        biography: biography.map(Into::into),
        credits: if name == "Wim Wenders" {
            wenders()
        } else {
            vec![]
        },
    })
}

/// What TMDB credits Wim Wenders with, enough to fill his page.
fn wenders() -> Vec<panorama_core::tmdb::PersonCredit> {
    [
        ("Anselm", "2023-10-12", "Director"),
        ("Submergence", "2018-03-02", "Director"),
        ("The Salt of the Earth", "2014-10-15", "Director"),
        ("Pina", "2011-02-24", "Director"),
        ("Palermo Shooting", "2008-11-20", "Director"),
        ("Don't Come Knocking", "2005-08-25", "Director"),
        ("Land of Plenty", "2004-10-07", "Director"),
        ("The Million Dollar Hotel", "2000-02-09", "Director"),
        ("Buena Vista Social Club", "1999-06-04", "Director"),
        ("The End of Violence", "1997-09-12", "Director"),
        ("Lisbon Story", "1994-12-16", "Director"),
        ("Faraway, So Close!", "1993-09-09", "Director"),
        ("Until the End of the World", "1991-09-12", "Director"),
        ("Wings of Desire", "1987-09-23", "Director"),
        ("Tokyo-Ga", "1985-04-24", "Director"),
        ("Paris, Texas", "1984-09-19", "Director"),
        ("The American Friend", "1977-06-24", "Director"),
        ("Kings of the Road", "1976-03-04", "Actor"),
    ]
    .into_iter()
    .enumerate()
    .map(
        |(index, (title, released, role))| panorama_core::tmdb::PersonCredit {
            tmdb_id: 900_000 + index as u64,
            kind: Kind::Movie,
            title: title.into(),
            released: released.into(),
            overview: None,
            backdrop: url::Url::parse(&format!("fixture://{}", STILLS[index % STILLS.len()].0))
                .ok(),
            poster: None,
            // Several roles on some films, as people have.
            roles: [
                (true, role),
                (role == "Director" && index % 3 == 0, "Screenwriter"),
                (index % 8 == 1, "Producer"),
            ]
            .into_iter()
            .filter(|(had, _)| *had)
            .map(|(_, role)| role.into())
            .collect(),
        },
    )
    .collect()
}

/// Match by name containment or complete director equality.
pub fn search(query: &str) -> Vec<FilmDetails> {
    let query = query.to_lowercase();
    films()
        .into_iter()
        .filter(|film| {
            film.name.to_lowercase().contains(&query)
                || film
                    .director
                    .iter()
                    .any(|director| director.to_lowercase() == query)
        })
        .collect()
}

/// The film-details fixture, with the selected card's opaque identifier.
pub fn details(id: &str) -> Option<FilmDetails> {
    if id == SHOW {
        return Some(show());
    }
    if let Some(film) = explore_films().into_iter().find(|film| film.id == id) {
        return Some(film);
    }
    let mut film = films().into_iter().find(|film| film.id == id)?;
    // The first film stands in for a TMDB-backed metadata addon; the rest for Cinemeta.
    if film.id == "tmdb:100" {
        film.people = people();
    }
    Some(film)
}

/// The fixture show: seasons, specials and an unaired episode on one page.
pub const SHOW: &str = "tmdb:200";

fn show() -> FilmDetails {
    let mut film = films().remove(1);
    film.id = SHOW.into();
    film.kind = Kind::Series;
    film.name = "The Long Coast".into();
    film.original_name = None;
    film.origin_country = None;
    film.runtime = None;
    film.release_info = Some("2024–".into());
    let episode = |season: u32, number: u32, released: &str| Episode {
        id: format!("{SHOW}:{season}:{number}"),
        season,
        number,
        numbered: true,
        title: [
            "The Harbour",
            "Low Tide",
            "A Letter Home",
            "Fog",
            "The Keeper",
            "Landfall",
        ][(number as usize - 1) % 6]
            .into(),
        overview: Some("A quiet, observant hour shaped by memory and time.".into()),
        thumbnail: url::Url::parse(&format!(
            "fixture://{}",
            STILLS[(season + number) as usize % 3].0
        ))
        .ok(),
        released: Some(released.into()),
        runtime: Some(42 + number % 9),
        streams: None,
    };
    film.episodes = (1..=6)
        .map(|number| episode(1, number, "2024-03-01"))
        .chain((1..=5).map(|number| episode(2, number, "2025-03-01")))
        .chain([episode(2, 6, "2099-03-01"), episode(0, 1, "2024-12-24")])
        .collect();
    film
}

/// `--film-resume` on the fixture show is partway through this episode.
pub fn resume_episode(id: &str) -> Option<String> {
    (id == SHOW).then(|| format!("{SHOW}:1:3"))
}

/// The first two episodes, so a fixture page shows both states.
pub fn watched(episodes: &[Episode]) -> std::collections::HashSet<String> {
    episodes.iter().take(2).map(|ep| ep.id.clone()).collect()
}

pub fn continue_items() -> Vec<ContinueItem> {
    [
        ("tmdb:101", 0.2),
        ("tmdb:105", 0.55),
        ("tmdb:106", 0.8),
        (SHOW, 0.35),
    ]
    .into_iter()
    .filter_map(|(id, fraction)| {
        let film = details(id)?;
        let duration_secs = 6600.0;
        Some(ContinueItem {
            film: FilmMeta {
                id: film.id,
                kind: film.kind,
                name: film.name,
                poster: film.poster,
            },
            resume: ResumePoint {
                offset_secs: duration_secs * fraction,
                duration_secs,
                video_id: resume_episode(id),
            },
            standing: Standing::InProgress,
        })
    })
    .collect()
}

/// One fixture addon with a single HD, 5.1 source, or none when `empty`.
pub fn streams(empty: bool) -> StreamsEvent {
    if empty {
        return StreamsEvent::NoSources;
    }
    let stream = serde_json::from_value(serde_json::json!({
        "url": "https://fixture.invalid/aftersun.mp4",
        "name": "Fixture 1080p",
        "description": "1080p DDP5.1",
    }));
    let key = serde_json::from_value::<AddonKey>("fixture#0".into());
    match (stream, key) {
        (Ok(stream), Ok(addon)) => StreamsEvent::Groups(Arc::new(vec![StreamGroup {
            addon,
            name: "Fixture".into(),
            embedded: false,
            state: StreamState::Ready(vec![StreamSource {
                stream,
                name: Some("Fixture 1080p".into()),
                title: Some("1080p DDP5.1".into()),
                description: Some("1080p DDP5.1".into()),
            }]),
        }])),
        _ => StreamsEvent::NoSources,
    }
}

#[cfg(test)]
mod search_tests {
    #[test]
    fn fixture_stream_is_playable_hd_surround() {
        let panorama_core::addons::StreamsEvent::Groups(groups) = super::streams(false) else {
            panic!("fixture groups");
        };
        let source = crate::film_display::first_playable(&groups).expect("playable");
        let quality = crate::film_display::Quality::from_source(&source);
        assert_eq!((quality.video, quality.channels), (Some("HD"), Some("5.1")));
        assert!(matches!(
            super::streams(true),
            panorama_core::addons::StreamsEvent::NoSources
        ));
    }

    #[test]
    fn fixture_matching_rule() {
        assert_eq!(super::search("past").len(), 3);
        assert_eq!(super::search("PAST").len(), 3);
        assert_eq!(super::search("Charlotte Wells").len(), 3);
        assert!(super::search("Charlotte").is_empty());
        assert!(super::search("night").is_empty());
        assert_eq!(super::search("").len(), 9);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn continue_films_are_told_apart_on_screen() {
        let names = continue_items()
            .into_iter()
            .map(|item| item.film.name)
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            ["Perfect Days", "Past Lives", "Aftersun", "The Long Coast"]
        );
    }
}

fn fixture_source(value: serde_json::Value, name: &str, title: &str) -> Option<StreamSource> {
    Some(StreamSource {
        stream: serde_json::from_value(value).ok()?,
        name: Some(name.into()),
        title: Some(title.into()),
        description: Some(title.into()),
    })
}

/// Three addons for the player's Sources panel: one with sources, one empty, one failed.
pub fn player_groups() -> Vec<StreamGroup> {
    let group = |key: &str, name: &str, state: StreamState| {
        serde_json::from_value::<AddonKey>(key.into())
            .ok()
            .map(|addon| StreamGroup {
                addon,
                name: name.into(),
                embedded: false,
                state,
            })
    };
    let sources = [
        fixture_source(
            serde_json::json!({"url": "https://fixture.invalid/aftersun-2160p.mp4"}),
            "Fixture 2160p HDR",
            "Aftersun 2160p HDR DDP5.1 14.2 GB",
        ),
        fixture_source(
            serde_json::json!({"url": "https://fixture.invalid/aftersun-1080p.mp4"}),
            "Fixture 1080p",
            "Aftersun 1080p BluRay 6.8 GB",
        ),
        fixture_source(
            serde_json::json!({"url": "https://fixture.invalid/aftersun-720p.mp4"}),
            "Fixture 720p",
            "Aftersun 720p WEB-DL 2.1 GB with a long release name that wraps onto a second line",
        ),
        // Padded the way some addons align columns in Stremio, with a star rating at the end.
        fixture_source(
            serde_json::json!({"url": "https://fixture.invalid/aftersun-remux.mp4"}),
            "1080P\u{200D}\u{200D}    \u{200D}\u{200D}\u{200D}⚡  〈Remux〉\u{200D} \u{200D}   ★★★★★",
            "☁︎  Aftersun (2022)\n▣  AVC ♬ DD · DTS-HD MA 5.1\n◈  29.2 GB · 44.8 Mbps · [TB Library]",
        ),
    ]
    .into_iter()
    .flatten()
    .chain(fixture_source(
        serde_json::json!({"infoHash": "0123456789abcdef0123456789abcdef01234567"}),
        "Fixture Torrent 1080p",
        "Aftersun 1080p BluRay x265
👤 128 💾 4.2 GB",
    ))
    .collect();
    [
        group("fixture#0", "Fixture Streams", StreamState::Ready(sources)),
        group("quiet#1", "Quiet Addon", StreamState::Empty),
        group(
            "broken#2",
            "Broken Addon",
            StreamState::Failed(panorama_core::addons::FailureKind::Offline),
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The film page's Sources sheet: [`player_groups`] and an AIOStreams set up three ways, which
/// prints far more about each source, over several lines.
pub fn film_groups() -> Vec<StreamGroup> {
    let file = "Aftersun.2022.2160p.WEB-DL.DV.HDR10.DDP5.1.Atmos.H.265-GROUP.mkv";
    let sources = [
        (
            serde_json::json!({
                "url": "https://fixture.invalid/aio-2160p.mkv",
                "behaviorHints": { "filename": file, "videoSize": 15_247_000_000_u64 },
            }),
            "[TB⚡] Torrentio 2160p",
            "🎥 WEB-DL 🎞️ HEVC 🏷️ GROUP\n📺 HDR10 | DV 🎧 Atmos | DD+ 🔊 5.1\n📦 14.2 GB ⏱️ 1h 42m 📅 3d 🔍 RARBG\n🌎 English | French | Italian",
        ),
        (
            serde_json::json!({
                "url": "https://fixture.invalid/aio-1080p.mkv",
                "behaviorHints": { "filename": "Aftersun.2022.1080p.BluRay.HDR10Plus.x265.mkv" },
            }),
            "🚀 FHD",
            "🎬 Aftersun (2022)\n🎧 DTS-HD MA 🔊 7.1 🇬🇧 / 🇫🇷\n📦 9.8 GB 🌱 12\n❌ Not Ready (RD) 🔍Comet",
        ),
        (
            serde_json::json!({"infoHash": "89abcdef0123456789abcdef0123456789abcdef"}),
            "AIOStreams P2P 720p",
            "Aftersun 2022 720p WEB-DL AAC 2.0\n👥 41 💾 1.9 GB ⚙️ 1337x",
        ),
    ];
    let sources = sources
        .into_iter()
        .filter_map(|(stream, name, text)| fixture_source(stream, name, text))
        .collect();
    let mut groups = player_groups();
    groups.extend(
        serde_json::from_value::<AddonKey>("com.aiostreams.fixture#4".into())
            .ok()
            .map(|addon| StreamGroup {
                addon,
                name: "AIOStreams".into(),
                embedded: false,
                state: StreamState::Ready(sources),
            }),
    );
    groups
}

/// The release a preview party's host plays. `listed` is the fixture torrent, which the guest's
/// addons have too; otherwise it is a file none of them do.
pub fn party_release(listed: bool) -> panorama_core::party::PartyRelease {
    panorama_core::party::PartyRelease {
        cached: None,
        addon: "host".into(),
        torrent: listed.then(|| panorama_core::party::TorrentRef {
            info_hash: "0123456789abcdef0123456789abcdef01234567".into(),
            file_idx: None,
        }),
        label: "Aftersun 2022 Theatrical 1080p BluRay x265".into(),
        binge_group: None,
        file_name: None,
        file_size: None,
    }
}

/// An addon whose copies name their cut, for a preview guest's Sources panel.
pub fn party_group() -> Option<StreamGroup> {
    let sources = [
        (
            "aftersun-theatrical.mp4",
            "Cuts 720p",
            "Aftersun 2022 Theatrical 720p WEB-DL 1.4 GB",
        ),
        (
            "aftersun-extended.mp4",
            "Cuts 2160p",
            "Aftersun 2022 Extended Cut 2160p BluRay 18.1 GB",
        ),
    ]
    .into_iter()
    .filter_map(|(file, name, title)| {
        let url = format!("https://fixture.invalid/{file}");
        fixture_source(serde_json::json!({ "url": url }), name, title)
    })
    .collect();
    Some(StreamGroup {
        addon: serde_json::from_value::<AddonKey>("cuts#3".into()).ok()?,
        name: "Cut Streams".into(),
        embedded: false,
        state: StreamState::Ready(sources),
    })
}

/// The people below whose name has `query` in it, as search finds them.
pub fn found_people(query: &str) -> Vec<panorama_core::tmdb::FoundPerson> {
    use panorama_core::credits::fold_name;
    let query = fold_name(query);
    people()
        .into_iter()
        .filter(|person| fold_name(&person.name).contains(&query))
        .map(|person| panorama_core::tmdb::FoundPerson {
            role: Some(match person.role.as_str() {
                "Cast" => "Actor",
                "Cinematography" => "Cinematographer",
                "Editor" => "Editor",
                "Music" => "Composer",
                _ => "Director",
            }),
            name: person.name,
            photo: person.photo,
            described: true,
        })
        .collect()
}

/// Cast and crew for the film page: a few with stills for photos, the rest with none.
pub fn people() -> Vec<panorama_core::credits::Person> {
    [
        ("Charlotte Wells", "Director, Screenplay", Some(0)),
        ("Paul Mescal", "Cast", Some(1)),
        ("Frankie Corio", "Cast", Some(2)),
        ("Celia Rowlson-Hall", "Cast", None),
        ("Sally Messham", "Cast", Some(0)),
        ("Brooklyn Toulson", "Cast", None),
        ("Spike Fearn", "Cast", Some(1)),
        ("Harry Perdios", "Cast", None),
        ("Gregory Oke", "Cinematography", None),
        ("Blair McClendon", "Editor", Some(2)),
        ("Oliver Coates", "Music", None),
    ]
    .into_iter()
    .map(|(name, role, still)| panorama_core::credits::Person {
        name: name.into(),
        role: role.into(),
        photo: still.and_then(|index: usize| {
            url::Url::parse(&format!("fixture://{}", STILLS[index].0)).ok()
        }),
    })
    .collect()
}

/// A sample of MUBI's awards and festivals for Aftersun. Logos come from the network, so
/// fixture tiles fall back to the bundled marks.
pub fn awards() -> Vec<panorama_core::credits::Award> {
    use panorama_core::credits::{AwardResult::*, Event};
    [
        (
            "BAFTA Awards",
            "baftas",
            9,
            Some("Outstanding Debut"),
            2023,
            Won,
        ),
        (
            "BAFTA Awards",
            "baftas",
            9,
            Some("Best Leading Actor"),
            2023,
            Nominated,
        ),
        (
            "BAFTA Awards",
            "baftas",
            9,
            Some("Outstanding British Film"),
            2023,
            Nominated,
        ),
        (
            "Independent Spirit Awards",
            "isas",
            7,
            Some("Best First Feature"),
            2023,
            Won,
        ),
        (
            "Cannes Film Festival",
            "cannes",
            1,
            Some("French Touch Prize of the Critics' Week Jury"),
            2022,
            Won,
        ),
        (
            "Cannes Film Festival",
            "cannes",
            1,
            Some("Critics Week Grand Prize"),
            2022,
            Nominated,
        ),
        (
            "Sundance Film Festival",
            "sundance",
            2,
            None,
            2023,
            Selected,
        ),
        (
            "Toronto International Film Festival",
            "toronto",
            8,
            None,
            2022,
            Selected,
        ),
        (
            "Academy Awards",
            "oscars",
            4,
            Some("Best Actor"),
            2023,
            Nominated,
        ),
        (
            "European Film Awards",
            "efas",
            30,
            Some("European Actor"),
            2022,
            Nominated,
        ),
        ("New York Film Festival", "nyff", 25, None, 2022, Selected),
    ]
    .into_iter()
    .map(
        |(body, slug, id, category, year, result)| panorama_core::credits::Award {
            body: body.into(),
            category: category.map(str::to_owned),
            year: Some(year),
            result,
            event: Some(Event {
                id,
                slug: slug.into(),
                logo: None,
                cover: None,
            }),
        },
    )
    .collect()
}

/// Made-up plays for a capture of Diagnostics' report.
pub fn playback_report(reports: &crate::playback::report::Reports) {
    use crate::{
        performance::Renderer,
        playback::{
            health::LinkHealth,
            model::{HostEvent, PlaybackError, PlaybackModel},
            picture::Setup,
            report::{Answer, Kind, Lookup, Party, Stage, Transport},
        },
    };
    use panorama_core::{addons::FailureKind, party::transport::PathKind};
    use std::time::{Duration, Instant};
    let ms = |ms| Some(Duration::from_millis(ms));
    reports.lookup(Some(Lookup {
        started: Instant::now(),
        first_answer: ms(412),
        first_playable: ms(640),
        finished: ms(25_004),
        failure: None,
        nobody_asked: false,
        answers: vec![
            Answer::Sources {
                found: 18,
                playable: 16,
            },
            Answer::Empty,
            Answer::Failed(FailureKind::Timeout),
        ],
        more: 0,
    }));
    let failed = reports.begin(Kind::Film, false);
    failed.transport(Transport::Torrent);
    failed.failed(PlaybackError::NoPeers);
    let playing = reports.begin(Kind::Film, true);
    playing.transport(Transport::Proxy);
    let setup = Setup {
        renderer: Renderer::GpuNext,
        hardware: true,
    };
    playing.started(setup, false, 128 << 20);
    playing.parallel(3);
    for (stage, at) in [
        (Stage::Answered, 184),
        (Stage::Resolved, 201),
        (Stage::PlayerStarted, 246),
        (Stage::Opened, 530),
        (Stage::Buffered, 571),
        (Stage::Decoder, 590),
        (Stage::Restarted, 618),
        (Stage::Moved, 660),
    ] {
        playing.preview(stage, at);
    }
    let model = PlaybackModel::new(String::new(), Default::default());
    playing.observe(
        &HostEvent::Link(LinkHealth {
            source_mbps: Some(14.2),
            download_mbps: Some(61.8),
            transfer_demanded: Some(true),
            held_seconds: 0.0,
            wait_for: None,
        }),
        &model,
    );
    reports.party(Party {
        drift: Some(-0.084),
        ..Party::new(false, [Some(PathKind::Direct)])
    });
}
