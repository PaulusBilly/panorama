//! One person in the party, drawn the same way in the lobby and in the player's panel.
use super::{PartyView, RosterRow};
use crate::theme::space;
use crate::theme::{
    Theme,
    typography::{LABEL, TypeStyle},
};
use gpui::{Animation, AnimationExt, AnyElement, Div, Transformation, div, prelude::*, px, svg};
use panorama_core::party::{Aside, MemberState, Problem};
use std::time::Duration;

const ROW: f32 = 44.0;
const SMALL: TypeStyle = TypeStyle {
    size: 12.0,
    ..LABEL
};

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
    }
}

/// Why someone's loading holds nobody up.
pub fn aside_note(aside: Aside) -> &'static str {
    match aside {
        Aside::Background => "Panorama is in the background",
        Aside::Choosing => "Choosing their own copy",
    }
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
pub fn row(row: &RosterRow, view: &PartyView, playing: bool, theme: Theme, reduced: bool) -> Div {
    let member = &row.member;
    let status = status(member.state, member.late, playing);
    let initial: String = member
        .name
        .chars()
        .take(1)
        .flat_map(char::to_uppercase)
        .collect();
    let marker = match status.marker {
        Marker::On => dot(theme.positive).into_any_element(),
        Marker::Still => dot(theme.ink_muted).into_any_element(),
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
                .gap(px(6.0))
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
        .when_some(
            member
                .problem
                .map(|problem| problem_note(problem, view.me == Some(member.member_id)))
                .or(member.aside.map(aside_note))
                .or((!member.release_matched).then_some("Different release")),
            |name, note| {
                name.child(
                    SMALL
                        .apply(div())
                        .text_color(if member.problem.is_some() {
                            theme.danger
                        } else {
                            theme.ink_muted
                        })
                        .child(note),
                )
            },
        );
    div()
        .min_h(px(ROW))
        .py(px(5.))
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
                .text_size(px(12.0))
                .child(initial),
        )
        .child(name)
        .child(
            LABEL
                .apply(div())
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(7.0))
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

fn dot(color: gpui::Rgba) -> Div {
    div().size(px(7.0)).rounded_full().bg(color)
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
        .text_size(px(12.0))
        .text_color(theme.ink.opacity(0.72))
        .child(initial)
}

#[cfg(test)]
mod tests {
    use super::*;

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
