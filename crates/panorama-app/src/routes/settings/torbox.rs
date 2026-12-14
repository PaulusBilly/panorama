//! Settings → Streaming → Watch party: a friend's own TorBox key, checked with TorBox before
//! it is kept.
use super::{Action, Page};
use gpui::{AppContext, Context, Entity, Focusable, Task, Window};
use gpui_component::input::{InputEvent, InputState};
use panorama_core::debrid::{ApiKey, TorBox, TorBoxError};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TorBoxAction {
    Add,
    Save,
    Cancel,
    Remove,
}

#[derive(Default)]
pub(super) struct TorBoxRow {
    pub saved: bool,
    pub editing: bool,
    pub checking: bool,
    /// Why the last key wasn't kept.
    pub note: Option<&'static str>,
    pub input: Option<Entity<InputState>>,
    _check: Option<Task<()>>,
}

impl Page {
    pub(super) fn load_torbox(&mut self) {
        self.torbox.saved = self
            .services
            .as_ref()
            .and_then(|services| services.store.as_deref())
            .and_then(crate::torbox_key::load)
            .is_some();
    }

    /// The key field, made when the row opens for editing.
    pub(super) fn torbox_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.torbox.editing || self.torbox.input.is_some() {
            return;
        }
        // Hidden while typed, like a password: friends may be watching a shared screen.
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("TorBox API key")
        });
        cx.subscribe_in(&input, window, |page, _, event, _, cx| match event {
            InputEvent::PressEnter { .. } => page.torbox(TorBoxAction::Save, cx),
            InputEvent::Change if page.torbox.note.is_some() => {
                page.torbox.note = None;
                cx.notify();
            }
            _ => {}
        })
        .detach();
        input.focus_handle(cx).focus(window, cx);
        self.torbox.input = Some(input);
    }

    pub(super) fn torbox(&mut self, action: TorBoxAction, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let row = &mut self.torbox;
        match action {
            TorBoxAction::Add => {
                row.editing = true;
                row.note = None;
            }
            TorBoxAction::Cancel => {
                *row = TorBoxRow {
                    saved: row.saved,
                    ..TorBoxRow::default()
                }
            }
            TorBoxAction::Remove => {
                if let Some(store) = services.store.as_deref()
                    && crate::torbox_key::save(store, None)
                {
                    row.saved = false;
                }
            }
            TorBoxAction::Save => {
                if row.checking {
                    return;
                }
                let Some(text) = row.input.as_ref().map(|input| input.read(cx).value()) else {
                    return;
                };
                let Ok(key) = ApiKey::new(&text) else {
                    row.note = Some("That isn’t a TorBox API key. Copy it from TorBox’s settings.");
                    cx.notify();
                    return;
                };
                row.checking = true;
                row.note = None;
                let check = services.runtime.spawn({
                    let key = key.clone();
                    async move { TorBox::new(key)?.check_key().await }
                });
                row._check = Some(cx.spawn(async move |page, cx| {
                    let checked = check.await.unwrap_or(Err(TorBoxError::Network));
                    let _ = page.update(cx, |page, cx| {
                        let kept = checked.is_ok()
                            && services
                                .store
                                .as_deref()
                                .is_some_and(|store| crate::torbox_key::save(store, Some(&key)));
                        let row = &mut page.torbox;
                        row.checking = false;
                        if kept {
                            *row = TorBoxRow {
                                saved: true,
                                ..TorBoxRow::default()
                            };
                        } else {
                            row.note = Some(match checked {
                                Err(TorBoxError::BadKey) => "TorBox didn’t accept this key.",
                                Err(TorBoxError::RateLimited) => {
                                    "TorBox is busy. Wait a minute, then try again."
                                }
                                Err(_) => "Couldn’t reach TorBox. Check your connection.",
                                Ok(()) => "Couldn’t save the key. Restart Panorama and try again.",
                            });
                        }
                        cx.notify();
                    });
                }));
            }
        }
        cx.notify();
    }
}

impl From<TorBoxAction> for Action {
    fn from(action: TorBoxAction) -> Self {
        Action::TorBox(action)
    }
}
