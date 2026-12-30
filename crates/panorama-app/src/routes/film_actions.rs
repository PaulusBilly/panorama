use super::*;
use crate::a11y::Spoken;
use crate::theme::space;
use crate::{
    button::{Button, Icon},
    film_display::Primary,
};
use gpui::{Div, div, prelude::*, px};

impl Film {
    /// Start playback, or sign in first.
    pub(super) fn primary_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.account, Account::SignedIn(_)) {
            self.sign_in(window, cx);
            return;
        }
        if self.missing_episodes().is_some() {
            self.load_details(true, cx);
            return;
        }
        if self.selected.is_none() {
            if !self.sources_loading {
                self.load_sources(true, cx);
            }
            return;
        }
        if let Some(selection) = self.selection() {
            self.open_player(selection, window, cx);
        }
    }
    /// What the Sources sheet lists: the sources of what Play would play.
    pub(crate) fn listed(&self) -> crate::source_sheet::Listed {
        crate::source_sheet::Listed {
            groups: self.groups.clone(),
            selected: self.selected,
            loading: self.sources_loading,
            taste: self.taste.clone(),
            episode: self.target_episode().is_some(),
        }
    }
    /// Ask the addons for fresh sources, bypassing the cached lookup and saved link.
    pub(crate) fn refresh_sources(&mut self, cx: &mut Context<Self>) {
        self.load_sources(true, cx);
    }
    /// Play a source picked by hand, from where the film was left.
    pub(crate) fn play_source(
        &mut self,
        source: crate::playback::selection::SourceRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = Some(source);
        if let Some(selection) = self.selection() {
            self.open_player(selection, window, cx);
        }
        cx.notify();
    }
    pub(super) fn open_sources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let film = cx.entity();
        let shell = self.shell.clone();
        // The sheet reads this page as it opens, so it opens once the page is free.
        window.defer(cx, move |window, cx| {
            let _ = shell.update(cx, |shell, cx| shell.open_sources(film, window, cx));
        });
    }
    /// Play what Play would, from its beginning instead of where it was left.
    fn start_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mut selection) = self.selection() {
            selection.start = crate::playback::selection::StartMode::Restart;
            self.open_player(selection, window, cx);
        }
    }
    fn open_player(
        &mut self,
        selection: crate::playback::selection::PlaybackSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let play = crate::party_prompt::Play::Selection(Box::new(selection));
        let _ = self
            .shell
            .update(cx, |shell, cx| shell.play_or_ask(play, window, cx));
    }
    /// What Play would play now: the selected source of the film or the target episode.
    pub(super) fn selection(&self) -> Option<crate::playback::selection::PlaybackSelection> {
        let mut film = self.metadata.clone()?;
        film.episodes = (*self.episodes).clone();
        Some(crate::playback::selection::PlaybackSelection {
            video_id: self.target.clone()?,
            film,
            groups: self.groups.clone(),
            source: self.selected?,
            start: self
                .resume_here()
                .map_or(crate::playback::selection::StartMode::Restart, |point| {
                    crate::playback::selection::StartMode::Resume(point.offset_secs)
                }),
            meta_base: self.meta_base.clone(),
            subtitles: self.subtitles.clone(),
            // Play does not wait for the subtitle files: a lookup still running follows the player.
            late_subtitles: self.subtitle_lookup.clone(),
        })
    }
    /// Host a watch party and open its lobby; the film plays once the host starts it there.
    pub(super) fn watch_together(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selection = self
            .selection()
            .filter(|_| matches!(self.account, Account::SignedIn(_)));
        let Some(selection) = selection else {
            self.primary_action(window, cx);
            return;
        };
        let _ = self
            .shell
            .update(cx, |shell, cx| shell.watch_together(selection, window, cx));
    }
    /// The resume point of what Play plays.
    pub(super) fn resume_here(&self) -> Option<panorama_core::stremio::ResumePoint> {
        self.resume_of(self.target.as_deref()?)
    }
    pub(super) fn actions(&mut self, view: ViewSettings, cx: &mut Context<Self>) -> Div {
        let signed_in = matches!(self.account, Account::SignedIn(_));
        // Signing in would not make a show that isn't out any more playable.
        let rest = (self.rest).filter(|rest| signed_in || *rest == Primary::ComingSoon);
        let primary = rest.unwrap_or_else(|| {
            Primary::at(signed_in, self.sources_loading, self.selected.is_some())
        });
        let missing = self
            .missing_episodes()
            .filter(|_| primary == Primary::Unavailable);
        let of_show = self.target_episode().is_some();
        let failed = self.sources_error
            && !self
                .groups
                .iter()
                .any(|group| matches!(group.state, panorama_core::addons::StreamState::Failed(_)));
        let problem = (primary == Primary::Unavailable)
            .then(|| match self.playable {
                _ if missing.is_some() => missing.map(str::to_owned),
                0 => crate::film_display::sources_problem(&self.groups, failed, of_show),
                // Something could play, so only the user's own filters rule it out.
                _ => Some(crate::film_display::all_hidden(of_show)),
            })
            .flatten();
        let episode = self.target_episode().map(super::episodes::code);
        let remaining = (primary == Primary::Play)
            .then(|| self.resume_here())
            .flatten()
            .and_then(|point| {
                crate::film_display::format_time_left(point.offset_secs, Some(point.duration_secs))
            });
        let label = match (&remaining, primary) {
            (Some(time), _) => match &episode {
                Some(code) => format!("Continue {code}, {time} left"),
                None => format!("Continue, {time} left"),
            },
            (None, Primary::Unavailable) => match &problem {
                Some(problem) if missing.is_some() => format!("{problem} Retry"),
                Some(problem) => format!("{problem} Retry sources"),
                None if self.sources_error => {
                    "Sources could not be loaded. Retry sources".to_owned()
                }
                None => "No playable source from your addons. Retry sources".to_owned(),
            },
            (None, Primary::Play) if episode.is_some() => {
                format!("Play {}", episode.as_deref().unwrap_or_default())
            }
            (None, primary) => primary.label().to_owned(),
        };
        // Resuming, the pill reads play, how far in, then the time left, as the Home hero does.
        // With nothing to play the pill turns grey and retries, so no extra status row is needed.
        let text = match (&remaining, &episode, primary) {
            (Some(time), Some(code), _) => format!("{code} · {time}"),
            (Some(time), None, _) => time.clone(),
            (None, Some(code), Primary::Play) => format!("Play {code}"),
            _ if missing.is_some() => "Retry".to_owned(),
            _ => primary.label().to_owned(),
        };
        let for_everyone = primary == Primary::Play
            && self
                .state
                .read(cx)
                .party
                .live
                .as_ref()
                .is_some_and(|party| party.plays_for_everyone());
        let (label, text) = if for_everyone {
            (
                "Play for everyone".to_owned(),
                "Play for everyone".to_owned(),
            )
        } else {
            (label, text)
        };
        let mut button = if primary == Primary::Unavailable {
            Button::glass("film-primary", text).leading(Icon::Retry)
        } else if rest.is_some() {
            Button::glass("film-primary", text)
        } else {
            Button::primary("film-primary", text)
        }
        .aria_label(label.clone())
        .busy(primary == Primary::Loading)
        .disabled(!primary.enabled())
        .reduced_motion(view.reduced)
        .focus(&self.primary, view.keyboard)
        .tab_stop(view.active)
        .on_click(cx.listener(|film, _, window, cx| film.primary_action(window, cx)));
        if primary == Primary::Play {
            button = button.leading(Icon::Play);
        }
        if primary == Primary::CaughtUp {
            button = button.leading(Icon::Check);
        }
        if remaining.is_some()
            && !for_everyone
            && let Some(point) = self.resume_here()
        {
            button = button.progress(point.progress());
        }
        let watchlist = Button::round(
            "film-watchlist",
            if self.saved { Icon::Check } else { Icon::Plus },
            if self.saved {
                "Remove from Watchlist"
            } else {
                "Add to Watchlist"
            },
        )
        .disabled(self.saving)
        .focus(&self.watchlist, view.keyboard)
        .tab_stop(view.active)
        .on_click(cx.listener(|film, _, window, cx| film.toggle_watchlist(window, cx)));
        let together = Button::round("film-watch-together", Icon::Users, "Watch together")
            .disabled(primary != Primary::Play)
            .focus(&self.watch_together, view.keyboard)
            .tab_stop(view.active)
            .on_click(cx.listener(|film, _, window, cx| film.watch_together(window, cx)));
        let sources = Button::round("film-sources", Icon::List, "Choose a source")
            .disabled(self.playable == 0 || !matches!(self.account, Account::SignedIn(_)))
            .focus(&self.sources_button, view.keyboard)
            .tab_stop(view.active)
            .on_click(cx.listener(|film, _, window, cx| film.open_sources(window, cx)));
        // Only beside a Continue: with nothing to resume, Play already starts at the beginning.
        let start_over = remaining.is_some().then(|| {
            let name = match &episode {
                Some(code) => format!("Start {code} over"),
                None => "Start over".to_owned(),
            };
            Button::round("film-start-over", Icon::StartOver, name)
                .focus(&self.start_over, view.keyboard)
                .tab_stop(view.active)
                .on_click(cx.listener(|film, _, window, cx| film.start_over(window, cx)))
        });
        let row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(space::MD)
            .child(button)
            .children(start_over)
            .child(sources)
            .child(watchlist)
            .child(together)
            .child(crate::a11y::status("film-primary-status", label));
        div()
            .flex()
            .flex_col()
            .child(row)
            .children(problem.map(|problem| {
                crate::theme::typography::LABEL
                    .apply(div())
                    .id("film-problem")
                    .announced(problem.clone())
                    .mt(space::MD)
                    .max_w(px(520.0))
                    .text_color(view.theme.ink_muted)
                    .child(problem)
            }))
    }
    pub(super) fn back(&self, view: ViewSettings, cx: &mut Context<Self>) -> Button {
        Button::round("film-back", Icon::ArrowLeft, "Back")
            .focus(&self.back, view.keyboard)
            .tab_stop(view.active)
            .on_click(cx.listener(|film, _, window, cx| {
                let entry = film.entry;
                let _ = film.shell.update(cx, |shell, cx| {
                    shell.back(window, cx);
                    if shell.is_current(entry) {
                        shell.go(crate::router::Destination::Home, window, cx);
                    }
                });
            }))
    }
    pub(super) fn retry(&self, view: ViewSettings, cx: &mut Context<Self>) -> Button {
        Button::glass("Retry details", "Retry details")
            .compact()
            .leading(Icon::Retry)
            .focus(&self.retry_details, view.keyboard)
            .tab_stop(view.active)
            .on_click(cx.listener(|film, _, _, cx| film.load_details(true, cx)))
    }
}
