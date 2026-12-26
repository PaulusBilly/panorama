//! One person in the party, drawn the same way in the lobby and in the player's panel.
use super::{HeardHealth, PartyView, RosterRow};
use crate::a11y::Spoken;
use crate::playback::health::format_mbps;
use crate::theme::space;
use crate::theme::{
    Theme, Typography,
    typography::{CAPTION, LABEL, TypeStyle},
};
use crate::ui;
use gpui::{Animation, AnimationExt, AnyElement, Div, Transformation, div, prelude::*, px, svg};
use panorama_core::party::{Aside, MemberState, Problem, SourceTrouble, media::Viewer};
use std::time::{Duration, Instant};

const ROW: f32 = 44.0;
const SMALL: TypeStyle = CAPTION;

/// What sits before a person's status word.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Marker {
    /// Filled in `positive`: ready or watching.
    On,
    /// Filled, muted: there and paused.
    Still,
    /// An empty ring: stepped away.
    Ring,
    Spinner,
    None,
}

/// How a person's status reads: the word, its marker, and whether it needs the host's eye.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Status {
    pub label: &'static str,
    pub marker: Marker,
    pub alert: bool,
}

/// `playing` is whether the party's film is open; before that, anyone holding it is Ready.
pub fn status(state: MemberState, late: bool, playing: bool) -> Status {
    let (label, marker, alert) = match state {
        MemberState::Failed => ("Can't play", Marker::None, true),
        MemberState::Away => ("Left the film", Marker::Ring, false),
        MemberState::Joining => ("Hasn't joined", Marker::Ring, false),
        MemberState::Loading if late => ("Catching up", Marker::Spinner, false),
        MemberState::Loading => ("Loading", Marker::Spinner, false),
        MemberState::Buffering => ("Buffering", Marker::Spinner, false),
        MemberState::Ready | MemberState::Paused | MemberState::Playing if !playing => {
            ("Ready", Marker::On, false)
        }
        MemberState::Ready => ("Ready", Marker::On, false),
        MemberState::Playing => ("Watching", Marker::On, false),
        MemberState::Paused => ("Paused", Marker::Still, false),
    };
    Status {
        label,
        marker,
        alert,
    }
}

/// The short reason under a name, for anyone in the party to read; `mine` on your own row.
/// It never names the addon: that stays on the machine whose addon it is.
pub fn problem_note(problem: Problem, mine: bool) -> &'static str {
    match (problem, mine) {
        (Problem::SignedOut, _) => "Not signed in",
        (Problem::NoAddons, _) => "No streaming addon",
        (Problem::FilmNotFound, _) => "Film not found in addons",
        (Problem::Unreachable, false) => "Can't reach their stream addon",
        (Problem::Unreachable, true) => "Can't reach your stream addon",
        (Problem::Slow, _) => "Stream addon too slow to answer",
        (Problem::AddonError, _) => "Stream addon answered with an error",
        (Problem::NoSources, _) => "No sources for this film",
        (Problem::WontPlay, false) => "Their copy won't play",
        (Problem::WontPlay, true) => "Your copy won't play",
        (Problem::NoDirect, false) => "Can't connect straight to the host",
        (Problem::NoDirect, true) => "You can't connect straight to the host",
    }
}

/// Why someone's loading holds nobody up.
pub fn aside_note(aside: Aside) -> &'static str {
    match aside {
        Aside::Background => "Panorama is in the background",
        Aside::Choosing => "Choosing their own copy",
        Aside::NoWait => "Asked not to be waited for",
    }
}

/// Why someone's source doesn't keep up, for the host. It never names the service: that stays
/// on the machine whose account it is.
pub fn trouble_note(trouble: SourceTrouble, mine: bool) -> &'static str {
    match (trouble, mine) {
        (SourceTrouble::Limited, false) => "Their source is limiting requests",
        (SourceTrouble::Limited, true) => "Your source is limiting requests",
        (SourceTrouble::Refused, false) => "Their source refused access",
        (SourceTrouble::Refused, true) => "Your source refused access",
        (SourceTrouble::ServerError, false) => "Their source has a server problem",
        (SourceTrouble::ServerError, true) => "Your source has a server problem",
        (SourceTrouble::Silent, false) => "Their source stopped sending",
        (SourceTrouble::Silent, true) => "Your source stopped sending",
        (SourceTrouble::Slow, false) => "Their source is slower than the film",
        (SourceTrouble::Slow, true) => "Your source is slower than the film",
    }
}

/// Host: how someone gets the video streamed from this computer.
fn stream_note(viewer: Viewer) -> &'static str {
    match viewer {
        Viewer { allowed: false, .. } => "You stopped streaming to them",
        Viewer { streams: false, .. } => "Hasn’t agreed to stream your video",
        Viewer { helps: true, .. } => "Streaming and passing it on",
        Viewer { .. } => "Streaming your video",
    }
}

/// What someone's player last measured, in one line. A figure nobody measured is left out: an
/// idle download with plenty loaded has no speed to show.
fn streaming_line(heard: HeardHealth, now: Instant) -> String {
    let health = heard.health;
    let mbps = |kbps: u32| format_mbps(f64::from(kbps) / 1000.0);
    let loaded = health.ahead_s.map(|ahead| match ahead {
        0..120 => format!("{ahead} s loaded"),
        _ => format!("{} min loaded", ahead / 60),
    });
    let speed = match (health.download_kbps, health.film_kbps) {
        (Some(down), Some(film)) => Some(format!("{} Mbps, film needs {}", mbps(down), mbps(film))),
        (Some(down), None) => Some(format!("{} Mbps", mbps(down))),
        (None, Some(film)) => Some(format!("film needs {} Mbps", mbps(film))),
        (None, None) => None,
    };
    let age = now.saturating_duration_since(heard.at).as_secs();
    let age = (age >= 5).then(|| format!("{age} s ago"));
    let parts = [loaded, speed].into_iter().flatten().collect::<Vec<_>>();
    if parts.is_empty() {
        return "Nothing measured yet".into();
    }
    parts.into_iter().chain(age).collect::<Vec<_>>().join(" · ")
}

/// How the player's panel draws people: the film is open, and the host may ask for figures.
#[derive(Clone, Copy, Debug, Default)]
pub struct Watching {
    /// Host: a line of streaming figures under each name.
    pub figures: bool,
}

/// "Host", "You", or both, beside a name.
pub fn role(row: &RosterRow, view: &PartyView) -> Option<&'static str> {
    let member = &row.member;
    let me = view.me == Some(member.member_id) || (member.is_host && view.is_host());
    match (member.is_host, me) {
        (true, true) => Some("Host · You"),
        (true, false) => Some("Host"),
        (false, true) => Some("You"),
        (false, false) => None,
    }
}

/// A person's row: initial, name and role, a note when their copy differs, and their status.
/// `health` is what this person's player last measured, for the host. `watching` is `None` in the
/// lobby, before the film opens.
pub fn row(
    row: &RosterRow,
    view: &PartyView,
    health: Option<HeardHealth>,
    watching: Option<Watching>,
    theme: Theme,
    reduced: bool,
) -> gpui::Stateful<Div> {
    let playing = watching.is_some();
    let member = &row.member;
    let mine = view.me == Some(member.member_id) || (member.is_host && view.is_host());
    let trouble = health
        .filter(|_| playing)
        .and_then(|heard| heard.health.trouble);
    let note = member
        .problem
        .map(|problem| (problem_note(problem, mine), true))
        .or(trouble.map(|trouble| (trouble_note(trouble, mine), true)))
        .or(member.aside.map(|aside| (aside_note(aside), false)))
        .or(row.stream.map(|viewer| (stream_note(viewer), false)))
        .or((!member.release_matched).then_some(("Different release", false)));
    let figures = health
        .filter(|_| watching.is_some_and(|watching| watching.figures))
        .map(|heard| streaming_line(heard, Instant::now()));
    let status = status(member.state, member.late, playing);
    let spoken = [
        Some(member.name.as_str()),
        self::role(row, view),
        Some(status.label),
        note.map(|(note, _)| note),
        figures.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ");
    let initial: String = member
        .name
        .chars()
        .take(1)
        .flat_map(char::to_uppercase)
        .collect();
    let marker = match status.marker {
        Marker::On => ui::status::dot(ui::status::Tone::Positive).into_any_element(),
        Marker::Still => ui::status::dot(ui::status::Tone::Neutral).into_any_element(),
        Marker::Ring => div()
            .size(px(7.0))
            .rounded_full()
            .border_1()
            .border_color(theme.ink_muted)
            .into_any_element(),
        Marker::Spinner => spinner(member.member_id, theme, reduced),
        Marker::None => div().into_any_element(),
    };
    let prominent = if playing {
        status.marker == Marker::On
    } else {
        status.marker == Marker::Spinner
    };
    let name = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            LABEL
                .apply(div())
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(space::SM)
                .child(div().min_w_0().truncate().child(member.name.clone()))
                .when_some(role(row, view), |name, role| {
                    name.child(
                        SMALL
                            .apply(div())
                            .flex_shrink_0()
                            .text_color(theme.ink_muted)
                            .child(role),
                    )
                }),
        )
        .when_some(note, |name, (note, alert)| {
            name.child(
                SMALL
                    .apply(div())
                    .text_color(if alert { theme.danger } else { theme.ink_muted })
                    .child(note),
            )
        })
        .when_some(figures, |name, figures| {
            name.child(
                SMALL
                    .apply(div())
                    .text_color(theme.ink_muted)
                    .child(figures),
            )
        });
    div()
        .id(("party-person", member.member_id as usize))
        .spoken(spoken)
        .min_h(px(ROW))
        .py(space::XS)
        .flex()
        .items_center()
        .gap(space::MD)
        .child(
            div()
                .size(px(30.0))
                .flex_shrink_0()
                .rounded_full()
                .bg(theme.surface_strong)
                .flex()
                .items_center()
                .justify_center()
                .caption()
                .child(initial),
        )
        .child(name)
        .child(
            LABEL
                .apply(div())
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(space::SM)
                .text_color(if status.alert {
                    theme.danger
                } else if prominent {
                    theme.ink
                } else {
                    theme.ink_muted
                })
                .w(px(108.))
                .child(
                    div()
                        .w(px(14.))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .child(marker),
                )
                .child(status.label),
        )
}

pub fn spinner(id: u32, theme: Theme, reduced: bool) -> AnyElement {
    let icon = svg()
        .path("loader-2.svg")
        .size(px(14.0))
        .text_color(theme.ink_muted);
    if reduced {
        return icon.into_any_element();
    }
    icon.with_animation(
        ("party-person-spin", id as usize),
        Animation::new(Duration::from_secs(1)).repeat(),
        |icon, delta| {
            icon.with_transformation(Transformation::rotate(gpui::radians(
                delta * std::f32::consts::TAU,
            )))
        },
    )
    .into_any_element()
}

/// Someone at the door: the roster's avatar, outlined and empty, since they aren't in yet.
pub fn outside(name: &str, theme: Theme) -> Div {
    let initial = name
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_default();
    div()
        .size(px(30.0))
        .flex_shrink_0()
        .rounded_full()
        .border_1()
        .border_color(theme.ink.opacity(0.32))
        .flex()
        .items_center()
        .justify_center()
        .caption()
        .text_color(theme.ink.opacity(0.72))
        .child(initial)
}

#[cfg(test)]
mod tests {
    use super::*;
    use panorama_core::party::SourceHealth;

    #[test]
    fn before_the_film_opens_everyone_holding_it_is_ready() {
        for state in [
            MemberState::Ready,
            MemberState::Paused,
            MemberState::Playing,
        ] {
            assert_eq!(status(state, false, false).label, "Ready");
        }
        assert_eq!(status(MemberState::Playing, false, true).label, "Watching");
        assert_eq!(status(MemberState::Paused, false, true).label, "Paused");
    }

    #[test]
    fn away_has_a_marker_and_only_a_failure_needs_attention() {
        assert_eq!(status(MemberState::Away, false, true).marker, Marker::Ring);
        assert_eq!(
            status(MemberState::Away, false, true).label,
            "Left the film"
        );
        assert_eq!(
            status(MemberState::Joining, false, true).label,
            "Hasn't joined"
        );
        assert!(status(MemberState::Failed, false, true).alert);
        assert!(!status(MemberState::Buffering, false, true).alert);
        assert_eq!(
            status(MemberState::Loading, true, true).label,
            "Catching up"
        );
    }
    #[test]
    fn figures_show_only_what_was_measured() {
        let now = Instant::now();
        let line = |ahead, down, film| {
            let health = SourceHealth::new(ahead, down, film, None);
            streaming_line(
                HeardHealth { health, at: now },
                now + Duration::from_secs(4),
            )
        };
        assert_eq!(
            line(Some(12.4), Some(9.0), Some(15.0)),
            "12 s loaded · 9.0 Mbps, film needs 15"
        );
        assert_eq!(
            line(Some(185.0), None, Some(15.0)),
            "3 min loaded · film needs 15 Mbps"
        );
        assert_eq!(line(None, Some(40.0), None), "40 Mbps");
        assert_eq!(line(None, None, None), "Nothing measured yet");
    }

    #[test]
    fn old_figures_say_how_old() {
        let at = Instant::now();
        let health = SourceHealth::new(Some(2.0), None, None, None);
        let line = streaming_line(HeardHealth { health, at }, at + Duration::from_secs(11));
        assert_eq!(line, "2 s loaded · 11 s ago");
    }

    #[test]
    fn a_problem_reads_from_where_you_sit() {
        assert_eq!(
            problem_note(Problem::Unreachable, false),
            "Can't reach their stream addon"
        );
        assert_eq!(
            problem_note(Problem::Unreachable, true),
            "Can't reach your stream addon"
        );
    }
}
