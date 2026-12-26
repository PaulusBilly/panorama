//! The one question a watch party asks before an action would change it for someone.
use crate::a11y::Spoken;
use crate::theme::Place;
use crate::theme::space;
use crate::{
    app::AppShell,
    button::Button,
    party_lobby::{CloseLobby, NextControl, PreviousControl},
    playback::{launch::Pick, selection::PlaybackSelection},
    router::Route,
    theme::{Theme, Typography, motion::*},
    transition::Tween,
};
use gpui::{
    BoxShadow, Context, FocusHandle, Render, WeakEntity, Window, div, point, prelude::*, px,
};
use panorama_core::{addons::FilmDetails, stremio::ResumePoint};
use std::time::Instant;

const WIDTH: f32 = 440.0;

/// A film to open, as whichever screen asked for it knows it.
pub enum Play {
    /// Sources are already picked.
    Selection(Box<PlaybackSelection>),
    /// The player looks the sources up.
    Launch {
        film: Box<FilmDetails>,
        video_id: String,
        resume: Option<ResumePoint>,
    },
}

impl Play {
    fn film(&self) -> &FilmDetails {
        match self {
            Self::Selection(selection) => &selection.film,
            Self::Launch { film, .. } => film,
        }
    }

    fn video_id(&self) -> &str {
        match self {
            Self::Selection(selection) => &selection.video_id,
            Self::Launch { video_id, .. } => video_id,
        }
    }
}

/// What the party needs an answer on, holding what happens on yes.
pub enum Ask {
    /// A friend is opening something other than the party's film.
    LeaveToPlay(Play),
    /// A friend is starting a party of their own.
    LeaveToHost(Box<PlaybackSelection>),
    /// The host is closing the film everyone is watching.
    StopFilm,
    /// The host is ending the party with friends in it. `shares` when they stream the film from
    /// this computer, so theirs ends too.
    EndParty {
        shares: bool,
    },
    Quit {
        restart: bool,
        shares: bool,
    },
    /// The host is about to pick a video file of their own to stream to friends.
    ShareFile,
    /// A delayed invite can outlive the party that was open when it arrived.
    JoinOther {
        invite: String,
        hosting: Option<bool>,
    },
    /// The host started a film while this friend was browsing.
    JoinFilm(Box<(FilmDetails, String, Pick)>),
    /// A magnet link came from outside Panorama: a web page can send one unasked, and playing
    /// a torrent shows this computer's address to everyone sharing it.
    PlayMagnet(Box<crate::opened_link::Magnet>),
}

/// The words of one question.
#[derive(Debug, Eq, PartialEq)]
pub struct Wording {
    pub title: String,
    pub body: String,
    pub confirm: &'static str,
    pub stay: &'static str,
    /// Confirming ends something for other people, so it looks like it.
    pub destructive: bool,
}

impl Ask {
    pub fn wording(&self) -> Wording {
        match self {
            Self::LeaveToPlay(play) => Wording {
                title: "Leave the party?".into(),
                body: format!(
                    "{} will play just for you. The party keeps going, and you can rejoin with the invite link.",
                    play.film().name
                ),
                confirm: "Leave and play",
                stay: "Stay in party",
                destructive: false,
            },
            Self::LeaveToHost(selection) => Wording {
                title: "Leave the party?".into(),
                body: format!(
                    "You'll start a new party for {}. The one you're in keeps going without you.",
                    selection.film.name
                ),
                confirm: "Leave and host",
                stay: "Stay in party",
                destructive: false,
            },
            Self::StopFilm => Wording {
                title: "Stop the film for everyone?".into(),
                body: "Your friends wait while you pick what's next. The party stays open."
                    .into(),
                confirm: "Stop film",
                stay: "Keep watching",
                destructive: true,
            },
            Self::Quit { restart, shares } => Wording {
                title: if *restart { "End the party and restart?" } else { "End the party and quit?" }.into(),
                body: if *shares {
                    "The video stops for your friends, who stream it from this computer. The invite link will stop working."
                } else {
                    "Your friends can keep watching on their own. The invite link will stop working."
                }.into(),
                confirm: if *restart { "End and restart" } else { "End and quit" },
                stay: "Keep the party",
                destructive: true,
            },
            Self::ShareFile => Wording {
                title: "Share a video file?".into(),
                body: "Friends stream it straight from this computer, over your upload. You and the friends who watch can see each other’s internet address. Only share videos you have the right to share."
                    .into(),
                confirm: "Choose file",
                stay: "Cancel",
                destructive: false,
            },
            Self::EndParty { shares } => Wording {
                title: "End the party?".into(),
                body: if *shares {
                    "Everyone is disconnected and the video stops for your friends, who stream it from this computer. The invite link stops working."
                } else {
                    "Everyone is disconnected and the invite link stops working. Friends can keep watching on their own."
                }
                .into(),
                confirm: "End party",
                stay: "Keep the party",
                destructive: true,
            },
            Self::JoinOther { hosting: None, .. } => Wording {
                title: "Join a watch party?".into(),
                body: "You received a watch party invite. Joining will stop anything you’re playing.".into(),
                confirm: "Join party",
                stay: "Not now",
                destructive: false,
            },
            Self::JoinOther { hosting: Some(true), .. } => Wording {
                title: "End your party and join?".into(),
                body: "Joining this invite ends the party you're hosting for everyone in it.".into(),
                confirm: "End and join",
                stay: "Keep my party",
                destructive: true,
            },
            Self::JoinOther { hosting: Some(false), .. } => Wording {
                title: "Switch parties?".into(),
                body: "Joining this invite takes you out of the party you're in.".into(),
                confirm: "Switch parties",
                stay: "Stay in party",
                destructive: false,
            },
            Self::JoinFilm(next) => Wording {
                title: "The party started a film".into(),
                body: format!(
                    "{} is playing for everyone. Watch it now, or join later from Watch party.",
                    next.0.name
                ),
                confirm: "Watch now",
                stay: "Not now",
                destructive: false,
            },
            Self::PlayMagnet(magnet) => Wording {
                title: "Play this torrent?".into(),
                body: format!(
                    "A link from outside Panorama asks to play {} (torrent {}). People sharing a torrent can see your IP address.",
                    magnet.name.as_deref().map_or_else(
                        || "a torrent with no name".to_owned(),
                        |name| shortened(name, 80)
                    ),
                    &magnet.hash[..8]
                ),
                confirm: "Play",
                stay: "Cancel",
                destructive: false,
            },
        }
    }
}

/// The dialog over the shell. Escape, like Stay, changes nothing.
pub struct PartyPrompt {
    shell: WeakEntity<AppShell>,
    ask: Option<Ask>,
    wording: Wording,
    root: FocusHandle,
    stay: FocusHandle,
    confirm: FocusHandle,
    /// What had focus before the question, for Stay to hand it back.
    back: Option<FocusHandle>,
    presence: Tween,
}

impl PartyPrompt {
    fn new(
        shell: WeakEntity<AppShell>,
        ask: Ask,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let back = window.focused(cx);
        let stay = cx.focus_handle();
        stay.focus(window, cx);
        let mut presence = Tween::fixed(0.0);
        presence.retarget(1.0, DURATION_FAST, Some(EASE_EDITORIAL), Instant::now());
        Self {
            shell,
            wording: ask.wording(),
            ask: Some(ask),
            root: cx.focus_handle().tab_stop(false),
            stay,
            confirm: cx.focus_handle(),
            back,
            presence,
        }
    }

    pub(crate) fn asks_about(&self, incoming: &str) -> bool {
        matches!(&self.ask, Some(Ask::JoinOther { invite, .. }) if crate::party::handoff::same_party(invite, incoming))
    }

    pub(crate) fn obsolete(&self, state: &crate::app_state::AppState) -> bool {
        match &self.ask {
            Some(Ask::JoinFilm(_) | Ask::StopFilm) => state
                .active_party()
                .and_then(|party| party.media())
                .is_none(),
            Some(
                Ask::EndParty { .. } | Ask::ShareFile | Ask::LeaveToHost(_) | Ask::LeaveToPlay(_),
            ) => state.active_party().is_none(),
            _ => false,
        }
    }

    /// The party moved on while it asked to join a film, so it asks about the newer one.
    pub(crate) fn swap_film(&mut self, next: Ask, cx: &mut Context<Self>) {
        if matches!(self.ask, Some(Ask::JoinFilm(_))) {
            self.wording = next.wording();
            self.ask = Some(next);
            cx.notify();
        }
    }

    fn answer(&mut self, yes: bool, window: &mut Window, cx: &mut Context<Self>) {
        let shell = self.shell.clone();
        let _ = shell.update(cx, |shell, cx| {
            shell.collect_handoff(Some(self), cx);
            let ask = self.ask.take().filter(|_| yes);
            let back = self.back.take().filter(|_| !yes);
            shell.answer_party_prompt(ask, back, window, cx)
        });
        cx.stop_propagation();
    }

    fn cycle(&self, window: &mut Window, cx: &mut Context<Self>) {
        let next = if self.stay.is_focused(window) {
            &self.confirm
        } else {
            &self.stay
        };
        next.focus(window, cx);
        cx.stop_propagation();
    }
}

impl Render for PartyPrompt {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, reduced, keyboard) = self
            .shell
            .upgrade()
            .map(|shell| {
                let shell = shell.read(cx);
                (shell.theme, shell.reduced_motion, shell.keyboard_navigation)
            })
            .unwrap_or((Theme::default(), false, true));
        let now = Instant::now();
        let progress = self.presence.value(now, reduced);
        if self.presence.moving(now, reduced) {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            window.request_animation_frame();
        }
        let width = (f32::from(window.viewport_size().width) - 40.0).min(WIDTH);
        let panel = div()
            .relative()
            .w(px(width))
            .px(space::XL)
            .pt(space::XL)
            .pb(space::XL)
            .flex()
            .flex_col()
            .bg(theme.surface)
            .text_color(theme.ink)
            .opacity(progress)
            .top(px(if reduced { 0.0 } else { 8.0 * (1.0 - progress) }))
            .shadow(vec![BoxShadow {
                inset: false,
                color: theme.shadow.into(),
                offset: point(px(0.0), px(24.0)),
                blur_radius: px(80.0),
                spread_radius: px(0.0),
            }])
            .child(
                div()
                    .id("party-prompt-title")
                    .titled(self.wording.title.clone(), 1)
                    .title()
                    .child(self.wording.title.clone()),
            )
            .child(
                div()
                    .id("party-prompt-body")
                    .spoken(self.wording.body.clone())
                    .mt(space::SM)
                    .label()
                    .text_color(theme.ink_muted)
                    .child(self.wording.body.clone()),
            )
            .child(
                div()
                    .mt(space::XL)
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(space::SM)
                    .child(
                        Button::glass("party-prompt-stay", self.wording.stay)
                            .compact()
                            .focus(&self.stay, keyboard)
                            .on_click(cx.listener(|prompt, _, window, cx| {
                                prompt.answer(false, window, cx)
                            })),
                    )
                    .child(
                        if self.wording.destructive {
                            Button::danger("party-prompt-confirm", self.wording.confirm)
                        } else {
                            Button::primary("party-prompt-confirm", self.wording.confirm)
                        }
                        .compact()
                        .reduced_motion(reduced)
                        .focus(&self.confirm, keyboard)
                        .on_click(
                            cx.listener(|prompt, _, window, cx| prompt.answer(true, window, cx)),
                        ),
                    ),
            );
        div()
            .id("party-prompt")
            .absolute()
            .inset_0()
            .occlude()
            .key_context("PanoramaLobby")
            .track_focus(&self.root)
            .role(gpui::Role::AlertDialog)
            .aria_label(self.wording.title.clone())
            .aria_description(self.wording.body.clone())
            .modal()
            .on_action(cx.listener(|prompt, _: &NextControl, window, cx| prompt.cycle(window, cx)))
            .on_action(
                cx.listener(|prompt, _: &PreviousControl, window, cx| prompt.cycle(window, cx)),
            )
            .on_action(
                cx.listener(|prompt, _: &CloseLobby, window, cx| prompt.answer(false, window, cx)),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(theme.scrim.opacity(0.72))
                    .opacity(progress),
            )
            .child(
                div()
                    .relative()
                    .size_full()
                    .below_titlebar()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(panel),
            )
    }
}

impl AppShell {
    /// Opens `play`, first asking a friend whose party is watching something else.
    pub(crate) fn play_or_ask(&mut self, play: Play, window: &mut Window, cx: &mut Context<Self>) {
        let elsewhere = self
            .state
            .read(cx)
            .party
            .live
            .as_ref()
            .is_some_and(|party| party.pulls_friend_away(&play.film().id, play.video_id()));
        if elsewhere {
            self.ask_party(Ask::LeaveToPlay(play), window, cx);
        } else {
            self.play_now(play, window, cx);
        }
    }

    /// Hosts a party on `selection`, first asking a friend already in someone else's.
    pub(crate) fn watch_together(
        &mut self,
        selection: PlaybackSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let in_friends_party = self
            .state
            .read(cx)
            .party
            .live
            .as_ref()
            .is_some_and(|party| !party.view.is_host() && party.view.ended().is_none());
        if in_friends_party {
            self.ask_party(Ask::LeaveToHost(Box::new(selection)), window, cx);
        } else {
            self.host_party(selection, window, cx);
        }
    }

    fn host_party(
        &mut self,
        selection: PlaybackSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state
            .update(cx, |state, cx| state.start_party(None, cx));
        self.open_party_lobby_as_host(selection, window, cx);
    }

    /// Whether the host would be cutting friends off by closing or ending now.
    fn host_with_friends(&self, cx: &gpui::App) -> bool {
        self.state
            .read(cx)
            .party
            .live
            .as_ref()
            .is_some_and(|party| {
                party.view.is_host()
                    && party.view.ended().is_none()
                    && party.view.roster.iter().any(|row| !row.member.is_host)
            })
    }

    fn shares_file(&self, cx: &gpui::App) -> bool {
        let party = self.state.read(cx).party.live.as_ref();
        party.is_some_and(crate::party::Party::is_sharing)
    }

    /// Has the host pick the video file to stream to friends.
    fn choose_party_file(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Share".into()),
        });
        cx.spawn(async move |shell, cx| {
            let Ok(Ok(Some(mut paths))) = paths.await else {
                return;
            };
            let _ = shell.update(cx, |shell, cx| {
                if let Some(path) = paths.pop() {
                    shell
                        .state
                        .update(cx, |state, cx| state.share_party_file(path, cx));
                }
            });
        })
        .detach();
    }

    /// The host is leaving the player: `true` when that needs a yes first.
    pub(crate) fn ask_before_closing_film(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let asks = self.host_with_friends(cx)
            && self
                .state
                .read(cx)
                .party
                .live
                .as_ref()
                .is_some_and(|party| party.media().is_some());
        if asks {
            self.ask_party(Ask::StopFilm, window, cx);
        }
        asks
    }

    pub(crate) fn request_quit(
        &mut self,
        restart: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.read(cx).closing || self.prompt.is_some() {
            return;
        }
        if self
            .state
            .read(cx)
            .active_party()
            .is_some_and(|party| party.view.is_host())
        {
            let shares = self.shares_file(cx);
            self.ask_party(Ask::Quit { restart, shares }, window, cx);
        } else {
            self.finish_quit(restart, window, cx);
        }
    }

    /// Leaves the party, asking first when that ends it for friends.
    pub(crate) fn leave_or_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.host_with_friends(cx) {
            let shares = self.shares_file(cx);
            self.ask_party(Ask::EndParty { shares }, window, cx);
        } else {
            self.state.update(cx, |state, cx| state.leave_party(cx));
        }
    }

    pub(crate) fn ask_party(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        let shell = cx.weak_entity();
        if self.prompt.is_some() || self.state.read(cx).closing {
            return;
        }
        self.prompt = Some(cx.new(|cx| PartyPrompt::new(shell, ask, window, cx)));
        cx.notify();
    }

    fn play_now(&mut self, play: Play, window: &mut Window, cx: &mut Context<Self>) {
        let id = play.film().id.clone();
        self.state.update(cx, |state, cx| match play {
            Play::Selection(selection) => state.playback.selection = Some(*selection),
            Play::Launch {
                film,
                video_id,
                resume,
            } => state.launch(*film, video_id, resume, Default::default(), cx),
        });
        self.navigate(Route::Player { id }, window, cx);
    }

    /// Closes the question, and on yes does what it held.
    fn answer_party_prompt(
        &mut self,
        ask: Option<Ask>,
        back: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt = None;
        window.focus(back.as_ref().unwrap_or(&self.focus), cx);
        match ask {
            Some(Ask::LeaveToPlay(play)) => {
                self.state.update(cx, |state, cx| state.leave_party(cx));
                self.play_now(play, window, cx);
            }
            Some(Ask::LeaveToHost(selection)) => self.host_party(*selection, window, cx),
            Some(Ask::StopFilm) => {
                if window.is_fullscreen() {
                    window.toggle_fullscreen();
                }
                self.leave_party_route(window, cx);
            }
            Some(Ask::Quit { restart, .. }) => self.finish_quit(restart, window, cx),
            Some(Ask::ShareFile) => self.choose_party_file(cx),
            Some(Ask::PlayMagnet(magnet)) => self.play_magnet(&magnet, window, cx),
            Some(Ask::EndParty { .. }) => self.state.update(cx, |state, cx| state.leave_party(cx)),
            Some(Ask::JoinOther { invite, .. }) => {
                if let Err(error) = self.join_party_now(&invite, None, window, cx) {
                    crate::debug::log(format!("party join refused: {error}"));
                }
            }
            // Only the film the party plays now; an older question launches nothing.
            Some(Ask::JoinFilm(next))
                if (self.state.read(cx).party.live.as_ref())
                    .and_then(|party| party.media())
                    .is_some_and(|media| joins(&next, &media.film_id, &media.video_id)) =>
            {
                let (film, video_id, pick) = *next;
                let id = film.id.clone();
                self.state
                    .update(cx, |state, cx| state.launch(film, video_id, None, pick, cx));
                self.navigate(Route::Player { id }, window, cx);
            }
            _ => cx.notify(),
        }
        self.offer_pending_invite(window, cx);
    }
}

/// `text` cut to `max` characters with an ellipsis, for names a link chose.
fn shortened(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("“{}…”", &text[..end]),
        None => format!("“{text}”"),
    }
}

/// Whether a question to join holds what the party plays now, down to the episode.
fn joins(next: &(FilmDetails, String, Pick), film_id: &str, video_id: &str) -> bool {
    next.0.id == film_id && next.1 == video_id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_magnet_asks_first_and_keeps_its_name_short() {
        let Some(crate::opened_link::OpenedLink::Magnet(magnet)) =
            crate::opened_link::OpenedLink::parse(&format!(
                "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn={}",
                "a".repeat(500)
            ))
        else {
            panic!("a valid magnet");
        };
        let wording = Ask::PlayMagnet(Box::new(magnet)).wording();
        assert_eq!(wording.confirm, "Play");
        assert!(wording.body.contains(&format!("“{}…”", "a".repeat(80))));
        assert!(!wording.body.contains(&"a".repeat(81)));
    }

    #[test]
    fn a_question_about_an_earlier_episode_joins_nothing() {
        let film = crate::fixtures::films().remove(0);
        let next = (film.clone(), format!("{}:1:1", film.id), Pick::default());
        assert!(joins(&next, &film.id, &format!("{}:1:1", film.id)));
        assert!(!joins(&next, &film.id, &format!("{}:1:2", film.id)));
        assert!(!joins(&next, "tt0", &format!("{}:1:1", film.id)));
    }

    #[test]
    fn leaving_to_play_names_the_film() {
        let film = crate::fixtures::films().remove(0);
        let name = film.name.clone();
        let ask = Ask::LeaveToPlay(Play::Launch {
            video_id: film.id.clone(),
            film: Box::new(film),
            resume: None,
        });
        assert!(ask.wording().body.starts_with(&name));
    }

    #[test]
    fn delayed_invite_uses_the_current_partys_consequences() {
        for (hosting, confirm, destructive) in [
            (Some(true), "End and join", true),
            (Some(false), "Switch parties", false),
            (None, "Join party", false),
        ] {
            let words = Ask::JoinOther {
                invite: String::new(),
                hosting,
            }
            .wording();
            assert_eq!(words.confirm, confirm);
            assert_eq!(words.destructive, destructive);
        }
    }

    #[test]
    fn only_questions_that_end_something_for_others_look_destructive() {
        for shares in [true, false] {
            for restart in [true, false] {
                assert!(Ask::Quit { restart, shares }.wording().destructive);
            }
            let end = Ask::EndParty { shares }.wording();
            assert!(end.destructive);
            // Friends streaming from this computer are never told they can keep watching.
            assert_eq!(end.body.contains("keep watching"), !shares);
        }
        assert!(!Ask::ShareFile.wording().destructive);
        assert!(Ask::StopFilm.wording().destructive);
        let film = crate::fixtures::films().remove(0);
        let leave = Ask::LeaveToPlay(Play::Launch {
            video_id: film.id.clone(),
            film: Box::new(film),
            resume: None,
        });
        assert!(!leave.wording().destructive);
    }
}
