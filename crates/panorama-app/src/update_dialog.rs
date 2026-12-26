//! What's new in a newer Panorama, and the one button that installs it. Opened from the sidebar's
//! update item, Settings' Check for updates, and Panorama → Check for Updates… on the Mac.
use crate::a11y::Spoken;
use crate::theme::Place;
use crate::theme::space;
use crate::{
    app::AppShell,
    app_state::AppState,
    button::Button,
    party_lobby::{CloseLobby, NextControl, PreviousControl},
    theme::{
        Theme, Typography,
        motion::*,
        typography::{BODY, CAPTION, LABEL, TypeStyle},
    },
    transition::Tween,
    updater::{Available, Install, Outcome, Version, notes::Block},
};
use gpui::{
    Context, Entity, FocusHandle, FontWeight, HighlightStyle, Render, SharedString, StyledText,
    Subscription, WeakEntity, Window, div, prelude::*, px,
};
use std::time::Instant;

const WIDTH: f32 = 560.0;
/// Release notes, a size under body text so a long list stays readable in the dialog.
const NOTE: TypeStyle = BODY;
const NOTE_HEADING: TypeStyle = LABEL;
const SMALL: TypeStyle = CAPTION;
/// Room left above and below the dialog.
const MARGIN: f32 = 48.0;

/// What the dialog is showing, from the app's update state.
#[derive(Clone, Debug)]
pub enum Shows {
    Checking,
    UpToDate,
    Failed,
    Available(Available),
}

impl Shows {
    pub fn of(state: &AppState) -> Self {
        let updates = &state.updates;
        match (&updates.available, updates.outcome) {
            (Some(available), _) => Self::Available(available.clone()),
            (None, _) if updates.checking => Self::Checking,
            (None, Some(Outcome::Failed)) => Self::Failed,
            (None, _) => Self::UpToDate,
        }
    }
}

/// The dialog's words for one state: title, the line under it, and the footer.
#[derive(Debug, Eq, PartialEq)]
pub struct Wording {
    pub title: String,
    pub subtitle: String,
    /// Beside the buttons: what Update does or did.
    pub status: Option<String>,
    pub dismiss: &'static str,
    /// The main button, absent when there's nothing to do.
    pub action: Option<&'static str>,
    /// Opens the installer in the browser instead, once updating in place failed.
    pub browser: Option<&'static str>,
    /// The main button is working.
    pub busy: bool,
    /// The status reads as a problem.
    pub problem: bool,
}

pub fn wording(shows: &Shows, install: &Install, mac: bool) -> Wording {
    let current = Version::current();
    let plain = |title: String, subtitle: String, action| Wording {
        title,
        subtitle,
        status: None,
        dismiss: "Close",
        action,
        browser: None,
        busy: false,
        problem: false,
    };
    let available = match shows {
        Shows::Checking => {
            return Wording {
                busy: true,
                ..plain(
                    "Checking for updates…".into(),
                    format!("You have Panorama {current}."),
                    None,
                )
            };
        }
        Shows::UpToDate => {
            return plain(
                "Panorama is up to date".into(),
                format!("You have {current}, the newest version."),
                None,
            );
        }
        Shows::Failed => {
            return plain(
                "Couldn't check for updates".into(),
                "Check your internet connection, then try again.".into(),
                Some("Try again"),
            );
        }
        Shows::Available(available) => available,
    };
    let version = available.version;
    let mut wording = Wording {
        title: format!("Panorama {version} is out"),
        subtitle: format!("You have {current}. Here's what changed."),
        status: None,
        dismiss: "Later",
        action: Some(if mac { "Download" } else { "Update" }),
        browser: None,
        busy: false,
        problem: false,
    };
    match install {
        Install::Idle if mac => {
            wording.status = Some("Opens the installer in your browser.".into());
        }
        Install::Idle => {}
        Install::Downloading(percent) => {
            wording.status = Some(format!("Downloading… {percent}%"));
            wording.action = Some("Update");
            wording.busy = true;
        }
        Install::Ready(ready) => {
            wording.status = Some(format!(
                "Downloaded. Panorama restarts into {}.",
                ready.version
            ));
            wording.action = Some("Restart to update");
        }
        Install::Opened => {
            wording.status = Some(
                if mac {
                    "Open the download, drag Panorama into Applications, then reopen Panorama."
                } else {
                    "Close Panorama, then open the download to install it."
                }
                .into(),
            );
            wording.dismiss = "Done";
            wording.action = Some("Download again");
        }
        Install::Failed => {
            wording.status = Some("The update didn't finish.".into());
            wording.browser = Some("Download in browser");
            wording.action = Some("Try again");
            wording.problem = true;
        }
    }
    wording
}

/// The dialog over the shell. Escape, like Later, closes it and changes nothing.
pub struct UpdateDialog {
    shell: WeakEntity<AppShell>,
    state: Entity<AppState>,
    root: FocusHandle,
    dismiss: FocusHandle,
    action: FocusHandle,
    browser: FocusHandle,
    /// Opens the release page, when what's new couldn't load.
    page: FocusHandle,
    /// The arrow keys scroll what's new; nothing in it takes the focus.
    notes: gpui::ScrollHandle,
    /// What had focus before, to hand back on close.
    back: Option<FocusHandle>,
    presence: Tween,
    _state: Subscription,
}

impl UpdateDialog {
    pub fn new(
        shell: WeakEntity<AppShell>,
        state: Entity<AppState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let back = window.focused(cx);
        let action = cx.focus_handle();
        let dismiss = cx.focus_handle();
        let available = state.read(cx).updates.available.is_some();
        if available { &action } else { &dismiss }.focus(window, cx);
        let mut presence = Tween::fixed(0.0);
        presence.retarget(1.0, DURATION_FAST, Some(EASE_EDITORIAL), Instant::now());
        Self {
            _state: cx.observe(&state, |_, _, cx| cx.notify()),
            shell,
            state,
            root: cx.focus_handle().tab_stop(false),
            dismiss,
            action,
            browser: cx.focus_handle(),
            page: cx.focus_handle(),
            notes: gpui::ScrollHandle::new(),
            back,
            presence,
        }
    }

    /// Closes the dialog and offers an invite opened while it was up.
    fn later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
        let _ = self
            .shell
            .update(cx, |shell, cx| shell.offer_pending_invite(window, cx));
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = self.back.take();
        let _ = self.shell.update(cx, |shell, cx| {
            shell.update_dialog = None;
            window.focus(back.as_ref().unwrap_or(&shell.focus), cx);
            cx.notify();
        });
        cx.stop_propagation();
    }

    fn act(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shows = Shows::of(self.state.read(cx));
        if matches!(shows, Shows::Failed) {
            self.state
                .update(cx, |state, cx| state.check_updates(true, cx));
            return;
        }
        let restart = self.state.update(cx, |state, cx| state.install_update(cx));
        if restart {
            self.close(window, cx);
            let _ = self
                .shell
                .update(cx, |shell, cx| shell.request_quit(true, window, cx));
        }
    }

    fn download_in_browser(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            if let Some(available) = &state.updates.available {
                cx.open_url(&available.installer());
                state.updates.install = Install::Opened;
                cx.notify();
            }
        });
    }

    fn cycle(&self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let words = wording(
            &Shows::of(state),
            &state.updates.install,
            cfg!(target_os = "macos"),
        );
        // Only the buttons that show: focus on another would leave the dialog, and Escape with it.
        // One at work shows no focus and does nothing.
        let unread = matches!(Shows::of(state), Shows::Available(it) if it.releases.is_none());
        let mut stops = Vec::from_iter(unread.then_some(&self.page));
        stops.push(&self.dismiss);
        stops.extend(words.browser.map(|_| &self.browser));
        stops.extend(words.action.filter(|_| !words.busy).map(|_| &self.action));
        let at = stops.iter().position(|stop| stop.is_focused(window));
        let next = match (at, forward) {
            (Some(at), true) => (at + 1) % stops.len(),
            (Some(at), false) => (at + stops.len() - 1) % stops.len(),
            (None, _) => 0,
        };
        stops[next].focus(window, cx);
        cx.stop_propagation();
    }
}

impl Render for UpdateDialog {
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
        let state = self.state.read(cx);
        let shows = Shows::of(state);
        let install = state.updates.install.clone();
        let words = wording(&shows, &install, cfg!(target_os = "macos"));
        // A button that goes, such as Try again while it checks, takes the focus along.
        if (words.action.is_none() && self.action.is_focused(window))
            || (words.browser.is_none() && self.browser.is_focused(window))
        {
            self.dismiss.focus(window, cx);
        }
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - 40.0).min(WIDTH);
        let tall = f32::from(viewport.height) - crate::titlebar::SAFE_TOP - MARGIN * 2.0;
        let notes = match &shows {
            Shows::Available(available) => Some(changelog(
                available,
                &self.notes,
                (&self.page, keyboard),
                theme,
                cx,
            )),
            _ => None,
        };
        let downloading = match install {
            Install::Downloading(percent) => Some(f32::from(percent) / 100.0),
            _ => None,
        };
        let footer = div()
            .flex_none()
            .px(space::XL)
            .pt(space::LG)
            .pb(space::LG)
            .when(notes.is_some(), |footer| {
                footer.border_t_1().border_color(theme.rule)
            })
            .flex()
            .flex_col()
            .gap(space::MD)
            .when_some(downloading, |footer, done| {
                footer.child(crate::ui::progress::inline(done).w_full())
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(space::SM)
                    .when_some(words.status.clone(), |row, status| {
                        row.child(
                            LABEL
                                .apply(div())
                                .flex_1()
                                .min_w(px(200.0))
                                .text_color(if words.problem {
                                    theme.danger
                                } else {
                                    theme.ink_muted
                                })
                                .id("update-status")
                                .announced(said_once(&status).to_owned())
                                .child(status),
                        )
                    })
                    .child(
                        Button::glass("update-dismiss", words.dismiss)
                            .compact()
                            .focus(&self.dismiss, keyboard)
                            .on_click(
                                cx.listener(|dialog, _, window, cx| dialog.later(window, cx)),
                            ),
                    )
                    .when_some(words.browser, |row, browser| {
                        row.child(
                            Button::glass("update-browser", browser)
                                .compact()
                                .focus(&self.browser, keyboard)
                                .on_click(
                                    cx.listener(|dialog, _, _, cx| dialog.download_in_browser(cx)),
                                ),
                        )
                    })
                    .when_some(words.action, |row, action| {
                        row.child(
                            Button::primary("update-action", action)
                                .compact()
                                .busy(words.busy)
                                .reduced_motion(reduced)
                                .focus(&self.action, keyboard)
                                .on_click(
                                    cx.listener(|dialog, _, window, cx| dialog.act(window, cx)),
                                ),
                        )
                    }),
            );
        let panel = div()
            .relative()
            .w(px(width))
            .max_h(px(tall.max(240.0)))
            .flex()
            .flex_col()
            .bg(theme.surface)
            .text_color(theme.ink)
            .opacity(progress)
            .top(px(if reduced { 0.0 } else { 8.0 * (1.0 - progress) }))
            .shadow(crate::theme::elevation::dialog_shadow(theme))
            .child(
                div()
                    .flex_none()
                    .px(space::XL)
                    .pt(space::XL)
                    .pb(if notes.is_some() {
                        space::LG
                    } else {
                        space::XS
                    })
                    .child(
                        div()
                            .id("update-title")
                            .titled(words.title.clone(), 1)
                            .title()
                            .child(words.title.clone()),
                    )
                    .child(
                        div()
                            .mt(space::SM)
                            .label()
                            .text_color(theme.ink_muted)
                            .id("update-subtitle")
                            .announced(words.subtitle.clone())
                            .child(words.subtitle.clone()),
                    ),
            )
            .children(notes)
            .child(footer);
        div()
            .id("update-dialog")
            .absolute()
            .inset_0()
            .occlude()
            .key_context("PanoramaLobby")
            .track_focus(&self.root)
            .on_key_down(cx.listener(|dialog, event: &gpui::KeyDownEvent, _, cx| {
                let by = match event.keystroke.key.as_str() {
                    "up" => 60.0,
                    "down" => -60.0,
                    "pageup" => 300.0,
                    "pagedown" => -300.0,
                    _ => return,
                };
                let lowest = -f32::from(dialog.notes.max_offset().y);
                let offset = dialog.notes.offset();
                let y = (f32::from(offset.y) + by).clamp(lowest.min(0.0), 0.0);
                dialog.notes.set_offset(gpui::point(offset.x, px(y)));
                cx.stop_propagation();
                cx.notify();
            }))
            .role(gpui::Role::Dialog)
            .aria_label(words.title)
            .modal()
            .on_action(
                cx.listener(|dialog, _: &NextControl, window, cx| dialog.cycle(true, window, cx)),
            )
            .on_action(cx.listener(|dialog, _: &PreviousControl, window, cx| {
                dialog.cycle(false, window, cx)
            }))
            .on_action(cx.listener(|dialog, _: &CloseLobby, window, cx| dialog.later(window, cx)))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(theme.scrim.opacity(crate::theme::elevation::DIM_DIALOG))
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

/// Every release since this one, newest first, in a scrolling column.
fn changelog(
    available: &Available,
    scroll: &gpui::ScrollHandle,
    (page, keyboard): (&FocusHandle, bool),
    theme: Theme,
    cx: &mut Context<UpdateDialog>,
) -> gpui::Stateful<gpui::Div> {
    let column = div()
        .id("update-notes")
        .flex_1()
        .min_h(px(120.0))
        .overflow_y_scroll()
        .track_scroll(scroll)
        .border_t_1()
        .border_color(theme.rule)
        .px(space::XL)
        .pb(space::LG);
    let Some(releases) = &available.releases else {
        return column.child(
            div()
                .pt(space::LG)
                .flex()
                .flex_col()
                .items_start()
                .gap(space::MD)
                .child(
                    NOTE.apply(div())
                        .text_color(theme.ink_muted)
                        .child(crate::a11y::said(
                            "Couldn't load what's new. The release page lists every change.",
                        )),
                )
                .child(
                    Button::glass("update-release-page", "Open release page")
                        .compact()
                        .focus(page, keyboard)
                        .on_click(
                            cx.listener(|_, _, _, cx| cx.open_url(crate::updater::feed::PAGE)),
                        ),
                ),
        );
    };
    column.children(releases.iter().enumerate().map(|(index, release)| {
        let mut head = release.version.to_string();
        if let Some(date) = &release.date {
            head = format!("{head} · {date}");
        }
        div()
            .id(index)
            .pt(space::LG)
            .when(index > 0, |section| {
                section.mt(space::SM).border_t_1().border_color(theme.rule)
            })
            .child(
                SMALL
                    .apply(div())
                    .text_color(theme.ink_muted)
                    .id("version")
                    .titled(head.clone(), 2)
                    .child(head.clone()),
            )
            .children(
                (release.notes.iter().enumerate())
                    .map(|(index, block)| render_block(index, block, theme)),
            )
            .when(release.notes.is_empty(), |section| {
                section.child(
                    NOTE.apply(div())
                        .mt(space::SM)
                        .text_color(theme.ink_muted)
                        .child("No notes for this version."),
                )
            })
    }))
}

/// What of a status to announce: "Downloading… 40%" is news once, not at every percent.
fn said_once(status: &str) -> &str {
    match status.find('…') {
        Some(end) => &status[..end + '…'.len_utf8()],
        None => status,
    }
}

fn render_block(index: usize, block: &Block, theme: Theme) -> gpui::Stateful<gpui::Div> {
    let text = |runs: &[crate::updater::notes::Run]| {
        runs.iter().map(|run| run.text.as_str()).collect::<String>()
    };
    match block {
        Block::Heading(text) => NOTE_HEADING
            .apply(div())
            .id(index)
            .titled(text.clone(), 3)
            .mt(space::LG)
            .child(text.clone()),
        Block::Paragraph(runs) => NOTE
            .apply(div())
            .id(index)
            .spoken(text(runs))
            .mt(space::SM)
            .child(styled(runs)),
        Block::Bullet(runs) => NOTE
            .apply(div())
            .id(index)
            .spoken(text(runs))
            .mt(space::SM)
            .flex()
            .gap(space::SM)
            .child(div().flex_none().text_color(theme.ink_muted).child("•"))
            .child(div().flex_1().min_w_0().child(styled(runs))),
    }
}

/// `runs` as one text, its bold stretches in semibold.
fn styled(runs: &[crate::updater::notes::Run]) -> StyledText {
    let mut text = String::new();
    let mut bold = Vec::new();
    for run in runs {
        let start = text.len();
        text.push_str(&run.text);
        if run.bold {
            bold.push((
                start..text.len(),
                HighlightStyle {
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
            ));
        }
    }
    StyledText::new(SharedString::from(text)).with_highlights(bold)
}

impl AppShell {
    /// Opens the dialog; with `check`, looks for a newer version first.
    pub(crate) fn open_update(&mut self, check: bool, window: &mut Window, cx: &mut Context<Self>) {
        if check {
            self.state
                .update(cx, |state, cx| state.check_updates(true, cx));
        }
        self.menu.set_open(false);
        if self.update_dialog.is_none() {
            let shell = cx.weak_entity();
            let state = self.state.clone();
            self.update_dialog = Some(cx.new(|cx| UpdateDialog::new(shell, state, window, cx)));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::Release;

    fn available() -> Shows {
        let version = Version::parse("9.0.0").unwrap();
        Shows::Available(Available {
            version,
            releases: Some(vec![Release {
                version,
                date: None,
                notes: Vec::new(),
                installer: String::new(),
            }]),
        })
    }

    #[test]
    fn a_mac_downloads_in_the_browser_and_windows_installs_in_place() {
        let mac = wording(&available(), &Install::Idle, true);
        assert_eq!(mac.title, "Panorama 9.0.0 is out");
        assert_eq!(mac.action, Some("Download"));
        assert!(mac.status.unwrap().contains("browser"));
        let windows = wording(&available(), &Install::Idle, false);
        assert_eq!(windows.action, Some("Update"));
        assert_eq!(windows.status, None);
        assert_eq!(windows.dismiss, "Later");
    }

    #[test]
    fn update_says_how_far_it_has_got() {
        let downloading = wording(&available(), &Install::Downloading(40), false);
        assert!(downloading.busy);
        assert_eq!(downloading.status.as_deref(), Some("Downloading… 40%"));
        assert_eq!(said_once("Downloading… 40%"), "Downloading…");
        assert_eq!(said_once("Couldn't download it."), "Couldn't download it.");
        let ready = wording(
            &available(),
            &Install::Ready(crate::updater::Ready::preview("9.0.0")),
            false,
        );
        assert_eq!(ready.action, Some("Restart to update"));
        let failed = wording(&available(), &Install::Failed, false);
        assert!(failed.problem);
        assert_eq!(failed.action, Some("Try again"));
        assert_eq!(failed.browser, Some("Download in browser"));
        assert_eq!(ready.browser, None);
        let opened = wording(&available(), &Install::Opened, true);
        assert_eq!(opened.dismiss, "Done");
        let windows = wording(&available(), &Install::Opened, false);
        assert!(!windows.status.unwrap().contains("Applications"));
    }

    #[test]
    fn without_an_update_the_dialog_says_why() {
        let current = Version::current();
        let up = wording(&Shows::UpToDate, &Install::Idle, true);
        assert_eq!(up.title, "Panorama is up to date");
        assert!(up.subtitle.contains(&current.to_string()));
        assert_eq!(up.action, None);
        let failed = wording(&Shows::Failed, &Install::Idle, true);
        assert_eq!(failed.action, Some("Try again"));
        assert!(wording(&Shows::Checking, &Install::Idle, true).busy);
    }
}
