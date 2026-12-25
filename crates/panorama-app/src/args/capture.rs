//! What only captures, fixtures and debugging sessions set. A release build has the type, at
//! its defaults, and none of the flags; `--features capture` puts them back.

use std::path::PathBuf;

/// Options for screenshots, made-up data and automated parties.
#[derive(Clone)]
pub struct CaptureArgs {
    pub player_state: Option<crate::playback::fake::FixtureState>,
    pub play_url: Option<url::Url>,
    pub play_torrent: bool,
    /// Debug: play this info hash instead of the Big Buck Bunny one (never logged).
    pub torrent_hash: Option<String>,
    pub film_resume: bool,
    /// Press Play on Home's first fixture film with a resume point, as Continue does.
    pub play_hero: bool,
    /// Optional debug capture path.
    pub screenshot: Option<PathBuf>,
    /// Disable route motion.
    pub reduced_motion: bool,
    /// Capture against the real services and store, after the network has had time to answer.
    pub live: bool,
    /// Open the first award tile past its first lines.
    pub awards_expand_first: bool,
    /// The components page starts with its long labels and names on.
    pub worst_case: bool,
    /// Ordered scroll deltas; an infinite delta scrolls to the end.
    pub scroll: Vec<f32>,
    /// Expand the first visible card's image.
    pub hover_first_card: bool,
    /// With `--hover-first-card`, plays the pinned preview's trailer for a capture.
    pub hover_trailer: bool,
    /// With `--hover-trailer`, opens the card once its trailer shows, as a click would.
    pub open_trailer_card: bool,
    /// Show the first card's keyboard focus ring.
    pub focus_first_card: bool,
    /// Open the account popup before capture.
    pub open_account_menu: bool,
    /// Open the update dialog before capture.
    pub open_update: bool,
    /// Show a made-up update before capture: `available`, `downloading`, `ready`, `opened`,
    /// `install-failed`, `failed`, `checking` or `current`.
    pub update_preview: Option<String>,
    /// Open the sidebar's Join watch party field before capture.
    pub open_join: bool,
    /// Open Diagnostics' playback report over made-up plays before capture.
    pub open_report: bool,
    /// Show Diagnostics' Error reporting before capture: `off`, `sample` or
    /// `on`. Fixtures only, and nothing is sent.
    pub error_reporting: Option<String>,
    /// Run Diagnostics' Test playback at startup.
    pub test_playback: bool,
    /// Open the sign-in dialog before capture.
    pub open_sign_in: bool,
    /// Open the watch party lobby over a made-up party: `true` as its host, `false` as a friend.
    pub open_party_lobby: Option<bool>,
    /// `--party-alone`: the previewed party has only its host, for captures.
    pub party_alone: bool,
    /// Open one of the party's questions before capture.
    pub open_party_prompt: Option<String>,
    /// Measure five seconds of scrolling with 200 fixture cards.
    pub bench_scroll: bool,
    /// Present the fixture account as signed out.
    pub signed_out: bool,
    /// Return no fixture playback sources.
    pub no_sources: bool,
    /// Show the fixture stream addon as unreachable in the last health check.
    pub addon_trouble: bool,
    /// Hold fixture metadata in its initial loading state.
    pub film_loading: bool,
    /// Fixture runs hide torrents and files over 10 GB, as Settings can.
    pub source_filters: bool,
    /// Open a player panel before capture.
    pub open_panel: Option<crate::routes::player::panel::PanelId>,
    /// Show the seek range in its hovered look.
    pub hover_seek: bool,
    /// Enter fullscreen before capture.
    pub fullscreen: bool,
    /// Playback settings for captures, as the stored JSON; never persisted.
    pub playback_settings: Option<crate::playback::output::PlaybackSettings>,
    /// Open a panel control before capture: `edit`, `color` or `select`.
    pub open_control: Option<String>,
    /// Subtitle preferences for captures, as the stored JSON; never persisted.
    pub subtitle_prefs: Option<crate::playback::subtitle_prefs::SubtitlePreferences>,
    /// Show the fixture addon preview on the Addons screen.
    pub addons_preview: bool,
    /// Show the fixture list in reorder mode.
    pub addons_reorder: bool,
    /// Show Sourcebox's inline remove confirmation.
    pub addons_confirm_remove: bool,
    /// Show the invalid-link error on the Addons screen.
    pub addons_error: bool,
    /// Open Home's catalog menu before capture.
    pub open_catalog_menu: bool,
    /// Debug: host a party; whatever the player opens is what it watches.
    pub party_host: bool,
    /// Debug: with `party_host`, stream this video file to the party.
    pub party_share: Option<PathBuf>,
    /// Debug: with `party_host`, press Start watching once every friend is ready.
    pub party_start: bool,
    /// Debug: agree to stream whatever file the host shares.
    pub party_accept: bool,
    /// Debug: the name to show in the party, for this run only.
    pub party_name: Option<String>,
    /// Debug: write the host's invite link here once it is ready.
    pub party_invite_file: Option<PathBuf>,
    /// Debug: open this film (`film:<id>`, `series:<id>` or `anime:<id>`) and play it.
    pub party_play: Option<(panorama_core::addons::Kind, String)>,
    /// Show a made-up party in the player for a capture: `host`, `host-details` with streaming
    /// figures on, `member`, `choose`, `ended` or `reconnecting`.
    pub party_preview: Option<String>,
    /// With `party_preview`, what matching by sound shows: one of `SOUND_PREVIEWS`.
    pub party_sound: Option<String>,
    /// Show this playback problem as if the startup check had found it.
    pub runtime_problem: Option<crate::playback::runtime::RuntimeProblem>,
}

impl CaptureArgs {
    pub(super) const NONE: Self = Self {
        player_state: None,
        play_url: None,
        play_torrent: false,
        torrent_hash: None,
        film_resume: false,
        play_hero: false,
        screenshot: None,
        reduced_motion: false,
        live: false,
        awards_expand_first: false,
        worst_case: false,
        scroll: Vec::new(),
        hover_first_card: false,
        hover_trailer: false,
        open_trailer_card: false,
        focus_first_card: false,
        open_account_menu: false,
        open_update: false,
        update_preview: None,
        open_join: false,
        open_report: false,
        error_reporting: None,
        test_playback: false,
        open_sign_in: false,
        open_party_lobby: None,
        party_alone: false,
        open_party_prompt: None,
        bench_scroll: false,
        signed_out: false,
        no_sources: false,
        addon_trouble: false,
        film_loading: false,
        source_filters: false,
        open_panel: None,
        hover_seek: false,
        fullscreen: false,
        playback_settings: None,
        open_control: None,
        subtitle_prefs: None,
        addons_preview: false,
        addons_reorder: false,
        addons_confirm_remove: false,
        addons_error: false,
        open_catalog_menu: false,
        party_host: false,
        party_share: None,
        party_start: false,
        party_accept: false,
        party_name: None,
        party_invite_file: None,
        party_play: None,
        party_preview: None,
        party_sound: None,
        runtime_problem: None,
    };
}

/// What [`super::Args`] reads when no capture flag was given.
pub(super) static NONE: CaptureArgs = CaptureArgs::NONE;

#[cfg(any(debug_assertions, feature = "capture"))]
mod flags {
    use super::CaptureArgs;
    use crate::{args::Args, router::Route};
    use std::ffi::OsString;

    /// The states of matching by sound `--party-sound` can show.
    const SOUND_PREVIEWS: [&str; 10] = [
        "unshared",
        "listening",
        "matched",
        "likely",
        "checking",
        "by-hand",
        "no-match",
        "cut",
        "passthrough",
        "unsupported",
    ];

    impl CaptureArgs {
        /// Reads `flag`, with its values from `rest`, into this and `args`.
        pub(in crate::args) fn read(
            &mut self,
            flag: &str,
            rest: &mut impl Iterator<Item = OsString>,
            args: &mut Args,
        ) -> Result<(), String> {
            match flag {
                "--screenshot" if self.screenshot.is_none() => {
                    let route = rest
                        .next()
                        .ok_or("--screenshot needs a route and output PNG path")?;
                    args.route =
                        Route::parse(route.to_str().ok_or("Route must be valid Unicode")?)?;
                    let path = rest.next().ok_or("--screenshot needs an output PNG path")?;
                    if path.is_empty() || path.to_string_lossy().starts_with("--") {
                        return Err("Missing output PNG path".into());
                    }
                    self.screenshot = Some(path.into());
                }
                "--route" => {
                    let route = rest.next().ok_or("--route needs a route")?;
                    args.route =
                        Route::parse(route.to_str().ok_or("Route must be valid Unicode")?)?;
                }
                "--reduced-motion" => self.reduced_motion = true,
                "--fixtures" => args.fixtures = true,
                "--live" => self.live = true,
                "--awards-expand-first" => self.awards_expand_first = true,
                "--worst-case" => self.worst_case = true,
                "--player-state" => {
                    let state = rest.next().ok_or("--player-state needs a state")?;
                    self.player_state = Some(
                        crate::playback::fake::FixtureState::parse(
                            state.to_str().ok_or("Invalid player state")?,
                        )
                        .ok_or("Invalid player state")?,
                    );
                    args.fixtures = true;
                }
                "--play-url" => {
                    let value = rest.next().ok_or("--play-url needs an HTTPS URL")?;
                    let url = value
                        .to_str()
                        .and_then(|value| url::Url::parse(value).ok())
                        .ok_or("Invalid playback URL")?;
                    if url.scheme() != "https"
                        || url.host_str().is_none()
                        || !url.username().is_empty()
                        || url.password().is_some()
                    {
                        return Err("Invalid playback URL".into());
                    }
                    self.play_url = Some(url);
                }
                "--party-host" => self.party_host = true,
                "--party-join" => {
                    args.party_join = Some(
                        rest.next()
                            .and_then(|value| value.into_string().ok())
                            .filter(|value| !value.is_empty())
                            .ok_or("--party-join needs a party link")?,
                    );
                }
                "--party-share" => {
                    self.party_share = Some(
                        rest.next()
                            .filter(|path| !path.is_empty())
                            .ok_or("--party-share needs a video file")?
                            .into(),
                    );
                }
                "--party-start" => self.party_start = true,
                "--party-accept" => self.party_accept = true,
                "--party-name" => {
                    self.party_name = Some(
                        rest.next()
                            .and_then(|value| value.into_string().ok())
                            .and_then(|value| crate::party::display_name(&value))
                            .ok_or("--party-name needs a name")?,
                    );
                }
                "--party-invite-file" => {
                    self.party_invite_file = Some(
                        rest.next()
                            .filter(|value| !value.is_empty())
                            .ok_or("--party-invite-file needs a path")?
                            .into(),
                    );
                }
                "--party-play" => {
                    let value = rest.next().ok_or("--party-play needs film:<id>")?;
                    match Route::parse(value.to_str().ok_or("Invalid film")?)? {
                        Route::Film { id, kind } => self.party_play = Some((kind, id)),
                        _ => return Err("--party-play needs film:<id>".into()),
                    }
                }
                "--play-torrent" => self.play_torrent = true,
                "--torrent-hash" => {
                    let hash = rest
                        .next()
                        .and_then(|value| value.into_string().ok())
                        .filter(|value| {
                            value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
                        })
                        .ok_or("--torrent-hash needs 40 hex digits")?;
                    self.torrent_hash = Some(hash.to_ascii_lowercase());
                }
                "--film-resume" => self.film_resume = true,
                "--play-hero" => self.play_hero = true,
                "--bench-scroll" => {
                    self.bench_scroll = true;
                    args.fixtures = true;
                }
                "--hover-first-card" => self.hover_first_card = true,
                "--open-trailer-card" => {
                    self.hover_first_card = true;
                    self.hover_trailer = true;
                    self.open_trailer_card = true;
                }
                "--hover-trailer" => {
                    self.hover_first_card = true;
                    self.hover_trailer = true;
                }
                "--focus-first-card" => self.focus_first_card = true,
                "--open-account-menu" => self.open_account_menu = true,
                "--open-update" => self.open_update = true,
                "--update" => {
                    self.update_preview = Some(
                        match rest.next().as_deref().and_then(|value| value.to_str()) {
                            Some(
                                state @ ("available" | "downloading" | "ready" | "opened"
                                | "install-failed" | "failed" | "checking" | "current"),
                            ) => state.into(),
                            _ => {
                                return Err("--update needs available, downloading, ready, opened, install-failed, failed, checking or current".into());
                            }
                        },
                    )
                }
                "--open-join" => self.open_join = true,
                "--open-report" => self.open_report = true,
                "--error-reporting" => {
                    self.error_reporting = Some(
                        match rest.next().as_deref().and_then(|value| value.to_str()) {
                            Some(state @ ("off" | "sample" | "on")) => state.into(),
                            _ => {
                                return Err("--error-reporting needs off, sample or on".into());
                            }
                        },
                    );
                }
                "--test-playback" => self.test_playback = true,
                "--open-sign-in" => self.open_sign_in = true,
                "--party-alone" => self.party_alone = true,
                "--open-party-lobby" => {
                    self.open_party_lobby = Some(
                        match rest.next().as_deref().and_then(|value| value.to_str()) {
                            Some("host") => true,
                            Some("member") => false,
                            _ => return Err("--open-party-lobby needs host or member".into()),
                        },
                    );
                }
                "--open-party-prompt" => {
                    let kind = rest
                        .next()
                        .and_then(|value| value.to_str().map(str::to_owned))
                        .filter(|value| {
                            matches!(
                                value.as_str(),
                                "leave"
                                    | "stop"
                                    | "end"
                                    | "quit"
                                    | "switch"
                                    | "next"
                                    | "magnet"
                                    | "share"
                            )
                        })
                        .ok_or(
                            "--open-party-prompt needs leave, stop, end, quit, switch, next, magnet or share",
                        )?;
                    self.open_party_prompt = Some(kind);
                }
                "--signed-out" => self.signed_out = true,
                "--no-sources" => self.no_sources = true,
                "--addon-trouble" => self.addon_trouble = true,
                "--film-loading" => self.film_loading = true,
                "--source-filters" => self.source_filters = true,
                "--hover-seek" => self.hover_seek = true,
                "--fullscreen" => self.fullscreen = true,
                "--open-control" => {
                    let value = rest.next().ok_or("--open-control needs a control")?;
                    match value.to_str() {
                        Some(
                            value @ ("edit" | "color" | "select" | "scroll" | "appearance"
                            | "tracks" | "confirm"),
                        ) => {
                            self.open_control = Some(value.to_owned());
                        }
                        _ => {
                            return Err(
                                "--open-control needs edit, color, select, scroll, appearance, tracks or confirm"
                                    .into(),
                            );
                        }
                    }
                }
                "--playback-settings" => {
                    let value = rest.next().ok_or("--playback-settings needs JSON")?;
                    let value = value.to_str().ok_or("Invalid playback settings")?;
                    self.playback_settings = Some(
                        crate::playback::output::PlaybackSettings::from_bytes(value.as_bytes()),
                    );
                }
                "--subtitle-prefs" => {
                    let value = rest.next().ok_or("--subtitle-prefs needs JSON")?;
                    let value = value.to_str().ok_or("Invalid subtitle preferences")?;
                    let json =
                        serde_json::from_str(value).map_err(|_| "Invalid subtitle preferences")?;
                    self.subtitle_prefs = Some(
                        crate::playback::subtitle_prefs::SubtitlePreferences::normalise(&json),
                    );
                }
                "--party-preview" => {
                    let kind = rest
                        .next()
                        .and_then(|value| value.to_str().map(str::to_owned))
                        .filter(|value| {
                            matches!(
                                value.as_str(),
                                "host"
                                    | "host-details"
                                    | "member"
                                    | "choose"
                                    | "ended"
                                    | "reconnecting"
                                    | "sharing"
                                    | "offer"
                            )
                        })
                        .ok_or(
                            "--party-preview needs host, host-details, member, choose, ended, reconnecting, sharing or offer",
                        )?;
                    self.party_preview = Some(kind);
                }
                "--party-sound" => {
                    let kind = rest
                        .next()
                        .and_then(|value| value.to_str().map(str::to_owned))
                        .filter(|value| SOUND_PREVIEWS.contains(&value.as_str()))
                        .ok_or_else(|| {
                            format!("--party-sound needs one of {}", SOUND_PREVIEWS.join(", "))
                        })?;
                    self.party_sound = Some(kind);
                }
                "--runtime-problem" => {
                    self.runtime_problem = Some(
                        rest.next()
                            .as_deref()
                            .and_then(|value| value.to_str())
                            .and_then(crate::playback::runtime::RuntimeProblem::parse)
                            .ok_or("--runtime-problem needs missing, zip, blocked or version")?,
                    );
                }
                "--open-panel" => {
                    use crate::routes::player::panel::PanelId;
                    self.open_panel = Some(
                        match rest.next().as_deref().and_then(|panel| panel.to_str()) {
                            Some("audio") => PanelId::Audio,
                            Some("sources") => PanelId::Sources,
                            Some("subtitles") => PanelId::Subtitles,
                            Some("settings") => PanelId::Settings,
                            Some("party") => PanelId::Party,
                            _ => {
                                return Err(
                                    "--open-panel needs audio, sources, subtitles, settings or party"
                                        .into(),
                                );
                            }
                        },
                    );
                }
                "--addons-reorder" => self.addons_reorder = true,
                "--addons-preview" => self.addons_preview = true,
                "--addons-confirm-remove" => self.addons_confirm_remove = true,
                "--addons-error" => self.addons_error = true,
                "--open-catalog-menu" => self.open_catalog_menu = true,
                "--scroll" => {
                    let value = rest.next().ok_or("--scroll needs a pixel delta or end")?;
                    let value = value.to_str().ok_or("Invalid scroll delta")?;
                    let delta = if value == "end" {
                        f32::INFINITY
                    } else {
                        value.parse::<f32>().map_err(|_| "Invalid scroll delta")?
                    };
                    if delta.is_nan() || delta == f32::NEG_INFINITY {
                        return Err("Invalid scroll delta".into());
                    }
                    self.scroll.push(delta);
                }
                _ => return Err("Unknown argument".into()),
            }
            Ok(())
        }
    }

    impl Args {
        /// Refuses flags that don't go together.
        pub(in crate::args) fn check_capture(&self) -> Result<(), String> {
            if self.party_host && self.party_join.is_some() {
                return Err("Choose --party-host or --party-join".into());
            }
            if self.party_share.is_some() && !self.party_host {
                return Err("--party-share requires --party-host".into());
            }
            if self.party_invite_file.is_some() && !self.party_host {
                return Err("--party-invite-file requires --party-host".into());
            }
            if self.torrent_hash.is_some() && !self.play_torrent {
                return Err("--torrent-hash requires --play-torrent".into());
            }
            let real_playback =
                self.play_file.is_some() || self.play_url.is_some() || self.play_torrent;
            if usize::from(self.play_file.is_some())
                + usize::from(self.play_url.is_some())
                + usize::from(self.play_torrent)
                > 1
                || (real_playback && self.player_state.is_some())
            {
                return Err("Choose one playback input".into());
            }
            if self.live && (self.screenshot.is_none() || self.fixtures) {
                return Err("--live needs --screenshot and no --fixtures".into());
            }
            Ok(())
        }
    }
}
