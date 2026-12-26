//! Optional keys of the user's own, used in place of Panorama's: MDBList's, for the ratings
//! on film cards, and TMDB's, for the English and original titles on film pages.
use super::{
    Addons, Slot,
    widgets::{View, section},
};
use crate::a11y::Spoken;
use crate::theme::space;
use crate::{button::Button, theme::Typography, ui};
use gpui::{Context, Div, Entity, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState};
use panorama_core::tmdb::TmdbError;

/// Whose key a section keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Provider {
    MdbList,
    Tmdb,
}

/// What a provider's section says.
struct Copy {
    name: &'static str,
    title: &'static str,
    about: &'static str,
    source: &'static str,
    /// Element ids: the field's Save, Remove and error.
    ids: [&'static str; 3],
}

impl Provider {
    fn copy(self) -> Copy {
        match self {
            Self::MdbList => Copy {
                name: "MDBList",
                title: "Film ratings",
                about: "Hovering a film shows its Letterboxd, IMDb and Rotten Tomatoes ratings, with data via MDBList. To use your own MDBList key instead of Panorama's, add it here. It stays on this device.",
                source: "Optional. Get a free key at mdblist.com → Preferences → API.",
                ids: ["mdblist-save", "mdblist-remove", "mdblist-error"],
            },
            Self::Tmdb => Copy {
                name: "TMDB",
                title: "TMDB titles",
                about: "Film pages show the original or romanized title below the English one, from TMDB. To use your own TMDB key instead of Panorama's, add it here. It stays on this device.",
                source: "Optional. Get a free key at themoviedb.org → Settings → API.",
                ids: ["tmdb-save", "tmdb-remove", "tmdb-error"],
            },
        }
    }
}

/// The key field and what became of the last save.
pub struct SavedKey {
    pub input: Entity<InputState>,
    /// The saved key's last four characters, as a hint of which key it is.
    saved: Option<String>,
    busy: bool,
    error: Option<TmdbError>,
}

fn hint(key: &str) -> String {
    key.chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

impl SavedKey {
    pub fn new(input: Entity<InputState>, saved: Option<&str>) -> Self {
        Self {
            input,
            saved: saved.map(hint),
            busy: false,
            error: None,
        }
    }
}

fn error_copy(error: TmdbError, name: &str) -> String {
    match error {
        TmdbError::Rejected => format!("{name} didn't accept this key. Check it and try again."),
        TmdbError::Network => {
            format!("Couldn't reach {name}. Check your connection and try again.")
        }
        TmdbError::Invalid => "Couldn't save the key. Try again.".into(),
    }
}

impl Addons {
    fn key(&mut self, provider: Provider) -> &mut SavedKey {
        match provider {
            Provider::MdbList => &mut self.mdblist,
            Provider::Tmdb => &mut self.tmdb,
        }
    }

    /// Check the typed key with its provider and keep it, or forget the saved one.
    pub(super) fn save_key(
        &mut self,
        provider: Provider,
        remove: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.key(provider).input.clone();
        let value = (!remove).then(|| input.read(cx).value().trim().to_owned());
        if self.key(provider).busy || value.as_deref().is_some_and(str::is_empty) {
            return;
        }
        let Some(services) = self.state.read(cx).services.clone() else {
            return;
        };
        let saved = self.key(provider);
        saved.busy = true;
        saved.error = None;
        let hinted = value.as_deref().map(hint);
        let mut job = match provider {
            Provider::MdbList => services.set_mdblist_key(value),
            Provider::Tmdb => services.set_tmdb_key(value),
        };
        let state = self.state.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = (&mut job.0).await.unwrap_or(Err(TmdbError::Invalid));
            // The screen may have closed, but the key still changed.
            if provider == Provider::MdbList && result.is_ok() {
                crate::ratings::forget();
            }
            if provider == Provider::Tmdb && result.is_ok() {
                state.update(cx, |state, cx| {
                    state.tmdb_revision += 1;
                    cx.notify();
                });
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let saved = this.key(provider);
                saved.busy = false;
                match result {
                    Ok(()) => {
                        saved.saved = hinted;
                        input.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    Err(error) => saved.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn key_section(
        &mut self,
        provider: Provider,
        view: View,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = view.theme;
        let copy = provider.copy();
        let [save_id, remove_id, error_id] = copy.ids;
        let saved = self.key(provider);
        let (busy, error, input) = (saved.busy, saved.error, saved.input.clone());
        let saved = saved.saved.clone();
        let section = section(copy.title, saved.as_ref().map(|_| "Key saved".into())).child(
            div()
                .mt(space::MD)
                .max_w(px(560.0))
                .id((save_id, 1usize))
                .spoken(copy.about)
                .body()
                .text_color(theme.ink_muted)
                .child(copy.about),
        );
        let section = match saved {
            Some(last) => {
                let focus = self.handle(Slot::KeyRemove(provider), cx);
                section.child(
                    div()
                        .mt(space::LG)
                        .min_h(px(48.0))
                        .border_b_1()
                        .border_color(theme.rule)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::LG)
                        .child(
                            div()
                                .id((remove_id, 1usize))
                                .spoken(format!("Key ending in {last}"))
                                .body()
                                .text_color(theme.ink)
                                .child(format!("Key ending in {last}")),
                        )
                        .child(
                            Button::glass(remove_id, if busy { "Removing" } else { "Remove key" })
                                .aria_label(format!("Remove {} key", copy.name))
                                .compact()
                                .busy(busy)
                                .reduced_motion(view.reduced)
                                .focus(&focus, view.keyboard)
                                .tab_stop(view.active)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.save_key(provider, true, window, cx)
                                })),
                        ),
                )
            }
            None => {
                let focus = self.handle(Slot::KeySave(provider), cx);
                let input_focus = gpui::Focusable::focus_handle(&input, cx);
                let focused = input_focus.is_focused(window);
                section.child(
                    ui::field::frame(focused, false)
                        .mt(space::LG)
                        .child(div().flex_1().min_w_0().child(ui::field::input(
                            Input::new(&input).aria_label(format!("{} API key", copy.name)),
                        )))
                        .child(
                            Button::glass(save_id, if busy { "Checking" } else { "Save" })
                                .aria_label(format!("Save {} key", copy.name))
                                .compact()
                                .busy(busy)
                                .reduced_motion(view.reduced)
                                .focus(&focus, view.keyboard)
                                .tab_stop(view.active)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.save_key(provider, false, window, cx)
                                })),
                        ),
                )
            }
        };
        let section = section.child(
            div()
                .mt(space::SM)
                .label()
                .text_color(theme.ink_muted)
                .child(copy.source),
        );
        section.when_some(error, |section, error| {
            section.child(
                div()
                    .id(error_id)
                    .mt(space::SM)
                    .label()
                    .text_color(theme.danger)
                    .alerted(error_copy(error, copy.name))
                    .child(error_copy(error, copy.name)),
            )
        })
    }
}
