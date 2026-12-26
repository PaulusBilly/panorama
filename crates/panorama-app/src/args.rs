//! Validated startup arguments.
use crate::router::Route;
use std::{ffi::OsString, ops::Deref, path::PathBuf};

mod capture;
pub use capture::CaptureArgs;

/// What the system passes when someone opens an invite link, the join page's room code link, an
/// addon's `stremio://` link or a `magnet:` link.
const INVITE_LINKS: [&str; 4] = [
    "panorama://party/",
    "panorama://join/",
    "stremio://",
    "magnet:",
];

/// The link a system launch carries. It is the whole command line, either `--open-url <link>` or
/// a bare `panorama://party/...`, so a crafted link cannot bring other flags with it.
fn opened_link(argv: &[OsString]) -> Result<Option<String>, String> {
    let text = |arg: &OsString| arg.to_str().map(str::to_owned);
    let marked = argv.iter().any(|arg| arg.to_str() == Some("--open-url"));
    let bare = argv.iter().enumerate().any(|(at, arg)| {
        arg.to_str()
            .is_some_and(|arg| INVITE_LINKS.iter().any(|prefix| arg.starts_with(prefix)))
            && (at == 0 || argv[at - 1].to_str() != Some("--party-join"))
    });
    match argv {
        [flag, url] if flag.to_str() == Some("--open-url") => {
            text(url).map(Some).ok_or_else(|| "Invalid link".to_owned())
        }
        _ if marked => Err("--open-url takes one link and nothing else".into()),
        [url] if bare => Ok(text(url)),
        _ if bare => Err("An opened link must be the only argument".into()),
        _ => Ok(None),
    }
}

/// One invocation's startup options. It reads as its [`CaptureArgs`] too, which are all at their
/// defaults unless this build takes capture flags and one was given.
#[derive(Clone)]
pub struct Args {
    /// Play this video file, over the preview data.
    pub play_file: Option<PathBuf>,
    /// Initial destination.
    pub route: Route,
    /// Initial logical window size; the window fills the screen without one.
    pub size: Option<(f32, f32)>,
    /// Use the in-process preview data.
    pub fixtures: bool,
    /// Debug: panic once the window is up, to check that a packaged build's crash report
    /// arrives. Reports only if the user turned that on.
    pub synthetic_panic: bool,
    /// Keep the store, its lock and the caches under this directory instead of the platform default.
    pub data_dir: Option<PathBuf>,
    /// Join this party link at startup, from `--party-join` or an opened invite link (never logged).
    pub party_join: Option<String>,
    /// An addon or magnet link the system opened Panorama with.
    pub opened: Option<crate::opened_link::OpenedLink>,
    #[cfg(any(debug_assertions, feature = "capture"))]
    capture: Option<std::sync::Arc<CaptureArgs>>,
}

impl Deref for Args {
    type Target = CaptureArgs;

    fn deref(&self) -> &CaptureArgs {
        #[cfg(any(debug_assertions, feature = "capture"))]
        if let Some(capture) = &self.capture {
            return capture;
        }
        &capture::NONE
    }
}

impl Args {
    /// Changes a capture option for this copy only, such as one that has had its effect.
    #[cfg(any(debug_assertions, feature = "capture"))]
    pub fn spend(&mut self, change: impl FnOnce(&mut CaptureArgs)) {
        if let Some(capture) = &mut self.capture {
            change(std::sync::Arc::make_mut(capture));
        }
    }

    /// No capture option is ever set in this build.
    #[cfg(not(any(debug_assertions, feature = "capture")))]
    pub fn spend(&mut self, _: impl FnOnce(&mut CaptureArgs)) {}

    /// Parse command line arguments without disk access.
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self, String> {
        let argv: Vec<OsString> = args.into_iter().collect();
        let link = opened_link(&argv)?;
        let mut args = argv.into_iter();
        let mut result = Self {
            play_file: None,
            route: Route::Home,
            size: None,
            fixtures: false,
            synthetic_panic: false,
            data_dir: None,
            party_join: None,
            opened: None,
            #[cfg(any(debug_assertions, feature = "capture"))]
            capture: None,
        };
        if let Some(link) = link {
            match crate::opened_link::OpenedLink::parse(&link) {
                Some(crate::opened_link::OpenedLink::Party(invite)) => {
                    result.party_join = Some(invite);
                }
                Some(opened) => result.opened = Some(opened),
                None => {}
            }
            return Ok(result);
        }
        #[cfg(any(debug_assertions, feature = "capture"))]
        let (mut capture, mut captures) = (CaptureArgs::NONE, false);
        while let Some(arg) = args.next() {
            match arg
                .to_str()
                .ok_or("Arguments must be valid Unicode except paths")?
            {
                "--size" => {
                    let size = args.next().ok_or("--size needs WxH")?;
                    let (w, h) = size
                        .to_str()
                        .and_then(|s| s.split_once('x'))
                        .ok_or("--size needs WxH")?;
                    let w: u32 = w.parse().map_err(|_| "Invalid window width")?;
                    let h: u32 = h.parse().map_err(|_| "Invalid window height")?;
                    if !(480..=16384).contains(&w) || !(400..=16384).contains(&h) {
                        return Err("Window size must be between 480x400 and 16384x16384".into());
                    }
                    result.size = Some((w as f32, h as f32));
                }
                "--play-file" => {
                    result.play_file = Some(
                        args.next()
                            .filter(|value| !value.is_empty())
                            .ok_or("--play-file needs a path")?
                            .into(),
                    );
                }
                "--data-dir" => {
                    result.data_dir = Some(
                        args.next()
                            .filter(|value| !value.is_empty())
                            .ok_or("--data-dir needs a path")?
                            .into(),
                    );
                }
                "--synthetic-panic" => result.synthetic_panic = true,
                #[cfg(any(debug_assertions, feature = "capture"))]
                flag => {
                    capture.read(flag, &mut args, &mut result)?;
                    captures = true;
                }
                #[cfg(not(any(debug_assertions, feature = "capture")))]
                _ => return Err("Unknown argument".into()),
            }
        }
        #[cfg(any(debug_assertions, feature = "capture"))]
        {
            result.capture = captures.then(|| std::sync::Arc::new(capture));
            result.check_capture()?;
        }
        let real_playback =
            result.play_file.is_some() || result.play_url.is_some() || result.play_torrent;
        if real_playback && !matches!(result.route, Route::Player { .. }) {
            result.route = Route::Player {
                id: "tmdb:100".into(),
            };
        }
        if result.player_state.is_some() && result.screenshot.is_none() {
            result.route = Route::Player {
                id: "tmdb:100".into(),
            };
        }
        result.fixtures |= result.screenshot.is_some() && !result.live || real_playback;
        Ok(result)
    }
}

impl std::fmt::Debug for Args {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Args")
            .field("fixtures", &self.fixtures)
            .field("player_state", &self.player_state)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    fn parse(args: &[&str]) -> Result<Args, String> {
        Args::parse(args.iter().map(OsString::from))
    }
    #[cfg(any(debug_assertions, feature = "capture"))]
    #[test]
    fn a_torrent_hash_is_validated_and_never_echoed() {
        let hash = "ABCDEF0123456789abcdef0123456789abcdef01";
        let args = parse(&["--play-torrent", "--torrent-hash", hash]).unwrap();
        assert_eq!(
            args.torrent_hash.as_deref(),
            Some(hash.to_lowercase().as_str())
        );
        assert!(!format!("{args:?}").contains("abcdef0123"));
        for bad in ["abc", "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"] {
            let error = parse(&["--play-torrent", "--torrent-hash", bad]).unwrap_err();
            assert!(!error.contains(bad));
        }
        let error = parse(&["--torrent-hash", hash]).unwrap_err();
        assert!(!error.contains(hash));
    }
    #[cfg(any(debug_assertions, feature = "capture"))]
    #[test]
    fn party_flags_parse_and_never_echo_the_link() {
        let link = "panorama://party/endpointabc?s=0123456789abcdef0123456789abcdef";
        let args = parse(&["--party-join", link, "--party-name", "  Sam  "]).unwrap();
        assert_eq!(args.party_join.as_deref(), Some(link));
        assert_eq!(args.party_name.as_deref(), Some("Sam"));
        assert!(!format!("{args:?}").contains("endpointabc"));
        let args = parse(&[
            "--party-host",
            "--party-invite-file",
            "/tmp/invite",
            "--party-play",
            "film:tt0111161",
        ])
        .unwrap();
        assert!(args.party_host);
        assert_eq!(
            args.party_play,
            Some((panorama_core::addons::Kind::Movie, "tt0111161".into()))
        );
        assert!(parse(&["--party-host", "--party-join", link]).is_err());
        assert!(parse(&["--party-invite-file", "/tmp/invite"]).is_err());
        assert!(parse(&["--party-play", "home"]).is_err());
        assert!(parse(&["--party-name", " "]).is_err());
    }
    #[cfg(any(debug_assertions, feature = "capture"))]
    #[test]
    fn a_route_opens_without_a_screenshot() {
        let args = parse(&["--route", "film:tt0111161"]).unwrap();
        assert_ne!(args.route, Route::Home);
        assert!(args.screenshot.is_none());
        assert!(parse(&["--route"]).is_err());
        assert!(parse(&["--route", "nowhere"]).is_err());
    }
    #[test]
    fn an_opened_invite_link_joins_and_a_broken_one_still_opens() {
        let link = crate::party::handoff::SAMPLE_INVITE;
        let args = parse(&[link]).unwrap();
        assert_eq!(args.party_join.as_deref(), Some(link));
        assert!(!format!("{args:?}").contains("endpoint"));
        let args = parse(&["panorama://party/broken?s=00"]).unwrap();
        assert_eq!(args.party_join, None);
        assert_eq!(args.route, Route::Home);
        let (ticket, secret) = link
            .strip_prefix("panorama://party/")
            .and_then(|rest| rest.split_once("?s="))
            .unwrap();
        let page_link = format!("panorama://party/{ticket}.{secret}/");
        let args = parse(&[&page_link]).unwrap();
        assert_eq!(args.party_join.as_deref(), Some(page_link.as_str()));
        assert!(parse(&["panorama://room/abc"]).is_err());
        let code_link = "panorama://join/K7MP4XQR";
        let args = parse(&[code_link]).unwrap();
        assert_eq!(args.party_join.as_deref(), Some(code_link));
        assert_eq!(parse(&["panorama://join/nope"]).unwrap().party_join, None);
        assert!(parse(&["notes.txt"]).is_err());
    }
    #[test]
    fn a_system_launch_carries_only_the_link() {
        let link = crate::party::handoff::SAMPLE_INVITE;
        let args = parse(&["--open-url", link]).unwrap();
        assert_eq!(args.party_join.as_deref(), Some(link));
        assert!(!args.fixtures);
        let args = parse(&["--open-url", "panorama://party/broken?s=00"]).unwrap();
        assert_eq!(args.party_join, None);
        assert!(parse(&[link]).is_ok());
    }
    #[cfg(any(debug_assertions, feature = "capture"))]
    #[test]
    fn every_runtime_problem_can_be_forced() {
        use crate::playback::runtime::RuntimeProblem;
        for (value, problem) in [
            ("missing", RuntimeProblem::Missing),
            ("zip", RuntimeProblem::RunningFromZip),
            ("blocked", RuntimeProblem::Blocked),
            ("version", RuntimeProblem::WrongVersion),
        ] {
            let args = parse(&["--runtime-problem", value]).unwrap();
            assert_eq!(args.runtime_problem, Some(problem));
        }
        assert!(parse(&["--runtime-problem", "gone"]).is_err());
        assert!(parse(&["--runtime-problem"]).is_err());
    }
    #[cfg(any(debug_assertions, feature = "capture"))]
    #[test]
    fn open_party_lobby_takes_a_side() {
        assert_eq!(
            parse(&["--open-party-lobby", "host"])
                .unwrap()
                .open_party_lobby,
            Some(true)
        );
        assert_eq!(
            parse(&["--open-party-lobby", "member"])
                .unwrap()
                .open_party_lobby,
            Some(false)
        );
        assert_eq!(parse(&[]).unwrap().open_party_lobby, None);
        assert!(parse(&["--open-party-lobby"]).is_err());
        assert!(parse(&["--open-party-lobby", "guest"]).is_err());
    }
    #[test]
    fn data_dir_takes_a_path() {
        let args = parse(&["--data-dir", "/tmp/pa"]).unwrap();
        assert_eq!(args.data_dir, Some(PathBuf::from("/tmp/pa")));
        assert_eq!(parse(&[]).unwrap().data_dir, None);
        assert!(parse(&["--data-dir"]).is_err());
        assert!(parse(&["--data-dir", ""]).is_err());
    }
    #[cfg(any(debug_assertions, feature = "capture"))]
    #[test]
    fn valid_arguments() {
        let args = parse(&[
            "--screenshot",
            "film:a:b",
            "out.png",
            "--size",
            "1280x800",
            "--reduced-motion",
        ])
        .unwrap();
        assert_eq!(
            args.route,
            Route::Film {
                id: "a:b".into(),
                kind: panorama_core::addons::Kind::Movie
            }
        );
        assert_eq!(args.size, Some((1280.0, 800.0)));
        assert!(args.reduced_motion);
        assert!(parse(&["--reduced-motion"]).unwrap().reduced_motion);
    }
    #[test]
    fn a_file_and_a_window_size_need_no_capture_flag() {
        let args = parse(&["--play-file", "/tmp/a.mkv", "--size", "1280x800"]).unwrap();
        assert_eq!(args.play_file, Some(PathBuf::from("/tmp/a.mkv")));
        assert_eq!(args.size, Some((1280.0, 800.0)));
        assert!(args.fixtures && matches!(args.route, Route::Player { .. }));
        assert_eq!(parse(&[]).unwrap().size, None);
        assert!(parse(&["--synthetic-panic"]).unwrap().synthetic_panic);
    }
    #[cfg(any(debug_assertions, feature = "capture"))]
    #[test]
    fn a_spent_option_stays_set_in_other_copies() {
        let args = parse(&["--bench-scroll", "--open-panel", "sources"]).unwrap();
        let mut page = args.clone();
        page.spend(|capture| capture.open_panel = None);
        assert!(page.open_panel.is_none() && page.bench_scroll);
        assert!(args.open_panel.is_some());
    }
    /// Only a release test run (`cargo test --release`) builds this.
    #[cfg(not(any(debug_assertions, feature = "capture")))]
    #[test]
    fn a_release_build_knows_no_capture_flag() {
        let kept = ["--size", "--play-file", "--data-dir", "--synthetic-panic"];
        for flag in FLAGS.iter().filter(|flag| !kept.contains(flag)) {
            let error = parse(&[flag, "home", "out.png"]).unwrap_err();
            assert_eq!(error, "Unknown argument", "{flag}");
        }
    }
    #[test]
    fn malformed_arguments() {
        for args in [
            vec!["--screenshot"],
            vec!["--screenshot", "home"],
            vec!["--theme", "dark"],
            vec!["--unknown"],
            vec!["--screenshot", "film:", "out.png"],
            vec!["--screenshot", "home", "out.png", "--size", "NaNx800"],
            vec!["--screenshot", "home", "out.png", "--size", "0x0"],
            vec!["--screenshot", "home", "out.png", "--size", "1280x800x1"],
        ] {
            assert!(parse(&args).is_err(), "{args:?}");
        }
    }

    /// Every flag `Args::parse` knows.
    const FLAGS: &[&str] = &[
        "--screenshot",
        "--route",
        "--size",
        "--reduced-motion",
        "--worst-case",
        "--fixtures",
        "--live",
        "--awards-expand-first",
        "--player-state",
        "--play-file",
        "--play-url",
        "--data-dir",
        "--party-host",
        "--party-join",
        "--party-share",
        "--party-start",
        "--party-accept",
        "--party-name",
        "--party-invite-file",
        "--party-play",
        "--play-torrent",
        "--torrent-hash",
        "--film-resume",
        "--play-hero",
        "--bench-scroll",
        "--hover-first-card",
        "--open-trailer-card",
        "--hover-trailer",
        "--focus-first-card",
        "--open-account-menu",
        "--open-update",
        "--update",
        "--open-join",
        "--open-report",
        "--synthetic-panic",
        "--error-reporting",
        "--test-playback",
        "--open-sign-in",
        "--party-alone",
        "--open-party-lobby",
        "--open-party-prompt",
        "--signed-out",
        "--no-sources",
        "--addon-trouble",
        "--film-loading",
        "--source-filters",
        "--hover-seek",
        "--fullscreen",
        "--open-control",
        "--playback-settings",
        "--subtitle-prefs",
        "--party-preview",
        "--party-sound",
        "--runtime-problem",
        "--open-panel",
        "--addons-reorder",
        "--addons-preview",
        "--addons-confirm-remove",
        "--addons-error",
        "--open-catalog-menu",
        "--scroll",
    ];
    /// Values some flag accepts, and some none does.
    const VALUES: &[&str] = &[
        "",
        "x",
        "home",
        "film:tt0111161",
        "host",
        "end",
        "1280x800",
        "/tmp/x",
        "{}",
        "on",
        "https://example.com/a.mkv",
        "abcdef0123456789abcdef0123456789abcdef01",
        "--unknown",
    ];

    fn invite_link() -> impl Strategy<Value = String> {
        prop_oneof![
            Just(crate::party::handoff::SAMPLE_INVITE.to_owned()),
            Just("panorama://join/K7MP4XQR".to_owned()),
            Just("panorama://join/K7MP4XQR ".to_owned()),
            "panorama://(party|join)/[a-z0-9?=.&/ -]{0,20}",
        ]
    }

    fn token() -> impl Strategy<Value = String> {
        prop_oneof![
            4 => proptest::sample::select(FLAGS).prop_map(str::to_owned),
            2 => proptest::sample::select(VALUES).prop_map(str::to_owned),
            3 => Just("--open-url".to_owned()),
            3 => invite_link(),
        ]
    }

    fn command_line() -> impl Strategy<Value = Vec<String>> {
        prop_oneof![
            1 => invite_link().prop_map(|link| vec![link]),
            1 => invite_link().prop_map(|link| vec!["--open-url".to_owned(), link]),
            10 => proptest::collection::vec(token(), 0..6),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 2048,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// A crafted link brought other flags with it (505e26abe): an opened link is the whole
        /// command line, sets nothing but the party to join, and is never echoed.
        #[test]
        fn an_opened_link_never_brings_other_flags_and_is_never_echoed(argv in command_line()) {
            let link = |arg: &String| INVITE_LINKS.iter().any(|prefix| arg.starts_with(prefix));
            let marked = argv.iter().any(|arg| arg == "--open-url");
            let bare = argv
                .iter()
                .enumerate()
                .any(|(at, arg)| link(arg) && (at == 0 || argv[at - 1] != "--party-join"));
            let parsed = Args::parse(argv.iter().map(OsString::from));
            match parsed {
                Ok(args) if marked || bare => {
                    let alone = (argv.len() == 1 && link(&argv[0]))
                        || (argv.len() == 2 && argv[0] == "--open-url");
                    prop_assert!(alone, "accepted {argv:?}");
                    let opened = &argv[argv.len() - 1];
                    prop_assert!(args.party_join.as_ref().is_none_or(|join| join == opened.trim()));
                    prop_assert!(!args.fixtures && args.data_dir.is_none() && !args.party_host);
                    prop_assert_eq!(args.route, Route::Home);
                }
                Ok(_) => {}
                Err(error) => {
                    for link in argv.iter().filter(|arg| link(arg)) {
                        prop_assert!(!error.contains(link.as_str()), "{error}");
                    }
                    prop_assert!(!error.contains("endpoint"), "{error}");
                }
            }
        }
    }
}
