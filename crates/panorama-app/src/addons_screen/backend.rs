//! Core calls for the Addons screen, always run on the services runtime.
//! Results come back over oneshot channels; the UI thread only awaits them.
use super::{
    fixture,
    model::{
        AddonError, DESCRIPTION_CAP, InstalledRow, MetaChoice, PreviewCard, RowPending, addon_name,
        capabilities, display_text, media_types,
    },
};
use futures::channel::oneshot;
use panorama_core::{
    addons::{
        AddonKey,
        manage::{AddonPreview, AddonUrl, InstallError, PreviewToken},
    },
    stremio::CoreSession,
};
use std::{
    future::Future,
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};
use tokio::{
    runtime::Handle,
    sync::{Mutex, MutexGuard},
};
use url::Url;

/// A confirmation the core or the fixture store will accept once.
pub enum Token {
    /// Issued by `CoreSession::preview`.
    Live(PreviewToken),
    /// Issued by the fixture store.
    Fixture,
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token { .. }")
    }
}

/// The list and the Film details choice, read together.
pub struct Snapshot {
    /// Installed addons in account order.
    pub rows: Vec<InstalledRow>,
    /// Addons that can supply film details.
    pub choices: Vec<MetaChoice>,
    /// Saved film details source; `None` is Automatic.
    pub meta: Option<AddonKey>,
}

/// A mutation's outcome plus the list as the core now holds it, when readable.
pub struct Done {
    /// Whether the core accepted the change.
    pub result: Result<(), AddonError>,
    /// Fresh state, also after a failure so the screen can resync. `None` keeps what is shown.
    pub snapshot: Option<Snapshot>,
}

type Reply<T> = oneshot::Receiver<T>;

/// Mutable in-memory list behind the fixture backend.
pub struct FixtureState {
    rows: Vec<InstalledRow>,
    meta: Option<AddonKey>,
    installs: usize,
}

/// Where addon operations run.
#[derive(Clone)]
pub enum Backend {
    /// The signed-in core session.
    Live(Arc<Mutex<CoreSession>>, Handle),
    /// In-memory addons for `--fixtures`.
    Fixture(Arc<StdMutex<FixtureState>>, Handle),
}

fn run<T: Send + 'static>(
    runtime: &Handle,
    work: impl Future<Output = T> + Send + 'static,
) -> Reply<T> {
    let (sender, receiver) = oneshot::channel();
    runtime.spawn(async move {
        let _ = sender.send(work.await);
    });
    receiver
}

/// Locks the session for a change to the addon collection, which starts by pulling the account's
/// current list. A first pull runs here without the lock, so an account that doesn't answer
/// fails the change without holding up sign-out or playback.
async fn lock_for_change(
    session: &Mutex<CoreSession>,
) -> Result<MutexGuard<'_, CoreSession>, InstallError> {
    let pulled = session.lock().await.refresh_collection().await?;
    pulled.await?;
    Ok(session.lock().await)
}

/// Runs one collection change and reads the list back, whether or not the change happened. A
/// change the account didn't take leaves the core's list ahead of it until the next pull, so
/// that list is withheld: the screen keeps the one a retry will start from.
async fn change<T>(
    session: &Mutex<CoreSession>,
    change: impl AsyncFnOnce(&mut CoreSession) -> Result<T, InstallError>,
) -> Done {
    match lock_for_change(session).await {
        Ok(mut session) => {
            let result = change(&mut session).await.map(|_| ()).map_err(Into::into);
            let mut done = done(&mut session, result).await;
            if matches!(done.result, Err(AddonError::Core(InstallError::ApiPush))) {
                done.snapshot = None;
            }
            done
        }
        Err(error) => done(&mut *session.lock().await, Err(error.into())).await,
    }
}

async fn snapshot(session: &mut CoreSession) -> Result<Snapshot, AddonError> {
    let installed = session.installed_addons();
    let mut rows = Vec::with_capacity(installed.len());
    let mut choices = vec![];
    for addon in &installed {
        let key = session.addon_key(addon).await?;
        let summary = addon.summary();
        let name = addon_name(&summary.name);
        if summary.movie_meta {
            choices.push(MetaChoice {
                key: key.clone(),
                name: name.clone(),
            });
        }
        rows.push(InstalledRow {
            key,
            name,
            version: display_text(&summary.version, 40),
            logo: summary.logo,
            capabilities: capabilities(&summary.resources),
            protected: summary.protected,
            configurable: summary.configurable,
            pending: RowPending::None,
        });
    }
    let meta = session.meta_source().await?;
    Ok(Snapshot {
        rows,
        choices,
        meta,
    })
}

/// `replaces` is the name of the addon `preview` takes the place of.
fn card(preview: &AddonPreview, replaces: Option<String>) -> PreviewCard {
    PreviewCard {
        name: addon_name(&preview.name),
        version: display_text(&preview.version, 40),
        description: preview
            .description
            .as_deref()
            .map(|text| display_text(text, DESCRIPTION_CAP))
            .filter(|text| !text.is_empty()),
        logo: preview.logo.clone(),
        capabilities: capabilities(&preview.resources),
        types: media_types(&preview.types),
        replaces,
        needs_setup: preview.configuration_required,
        setup: preview.configure_url.clone(),
    }
}

/// The name of the installed addon that installing `preview` removes. The same address again is
/// an update, which removes nothing.
async fn replaced(session: &mut CoreSession, preview: &AddonPreview) -> Option<String> {
    let key = preview
        .replaces
        .as_ref()
        .filter(|_| !preview.already_installed)?;
    for addon in &session.installed_addons() {
        if session.addon_key(addon).await.ok().as_ref() == Some(key) {
            return Some(addon_name(&addon.summary().name));
        }
    }
    None
}

async fn done(session: &mut CoreSession, result: Result<(), AddonError>) -> Done {
    Done {
        result,
        snapshot: snapshot(session).await.ok(),
    }
}

async fn pause() {
    tokio::time::sleep(Duration::from_millis(250)).await;
}

impl Backend {
    /// Pick the session when there is one, otherwise the fixture store.
    pub fn new(session: Option<Arc<Mutex<CoreSession>>>, runtime: Handle) -> Self {
        match session {
            Some(session) => Self::Live(session, runtime),
            None => Self::Fixture(
                Arc::new(StdMutex::new(FixtureState {
                    rows: fixture::rows(),
                    meta: None,
                    installs: 0,
                })),
                runtime,
            ),
        }
    }

    fn runtime(&self) -> &Handle {
        match self {
            Self::Live(_, runtime) | Self::Fixture(_, runtime) => runtime,
        }
    }

    fn fixture_snapshot(state: &FixtureState) -> Snapshot {
        Snapshot {
            rows: state.rows.clone(),
            choices: fixture::meta_choices(),
            meta: state.meta.clone(),
        }
    }

    /// Read the installed list and Film details choice.
    pub fn load(&self) -> Reply<Result<Snapshot, AddonError>> {
        match self {
            Self::Live(session, runtime) => {
                let session = session.clone();
                run(runtime, async move {
                    snapshot(&mut *session.lock().await).await
                })
            }
            Self::Fixture(state, runtime) => {
                let state = state.clone();
                run(runtime, async move {
                    let state = state.lock().unwrap_or_else(|p| p.into_inner());
                    Ok(Self::fixture_snapshot(&state))
                })
            }
        }
    }

    /// Fetch a manifest and keep its single-use confirmation.
    pub fn preview(&self, url: AddonUrl) -> Reply<Result<(PreviewCard, Token), AddonError>> {
        match self {
            Self::Live(session, runtime) => {
                let session = session.clone();
                run(runtime, async move {
                    // The session is held only to start and to finish; the download,
                    // which can take its full timeout, runs without it.
                    let fetch = lock_for_change(&session).await?.begin_preview(url).await?;
                    let fetched = fetch.run().await?;
                    let mut session = lock_for_change(&session).await?;
                    let preview = session.finish_preview(fetched).await?;
                    let replaces = replaced(&mut session, &preview).await;
                    let card = card(&preview, replaces);
                    let AddonPreview { token, .. } = preview;
                    Ok((card, Token::Live(token)))
                })
            }
            Self::Fixture(_, runtime) => run(runtime, async move {
                let _ = url;
                pause().await;
                Ok((fixture::preview_card(), Token::Fixture))
            }),
        }
    }

    /// Install exactly the previewed manifest. `keep_both` leaves another setup of the same
    /// addon installed beside it.
    pub fn install(&self, token: Token, keep_both: bool) -> Reply<Done> {
        match (self, token) {
            (Self::Live(session, runtime), Token::Live(token)) => {
                let session = session.clone();
                run(runtime, async move {
                    change(&session, async |session| {
                        if keep_both {
                            session.install_beside(token).await
                        } else {
                            session.install(token).await
                        }
                    })
                    .await
                })
            }
            (Self::Fixture(state, runtime), _) => {
                let state = state.clone();
                run(runtime, async move {
                    pause().await;
                    let mut state = state.lock().unwrap_or_else(|p| p.into_inner());
                    state.installs += 1;
                    let card = fixture::preview_card();
                    let key = serde_json::from_value(
                        format!("example-{}#fixture", state.installs).into(),
                    );
                    if let Ok(key) = key {
                        state.rows.push(InstalledRow {
                            key,
                            name: card.name,
                            version: card.version,
                            logo: None,
                            capabilities: card.capabilities,
                            protected: false,
                            configurable: false,
                            pending: RowPending::None,
                        });
                    }
                    Done {
                        result: Ok(()),
                        snapshot: Some(Self::fixture_snapshot(&state)),
                    }
                })
            }
            (backend, _) => run(backend.runtime(), async {
                Done {
                    result: Err(AddonError::Core(InstallError::InvalidToken)),
                    snapshot: None,
                }
            }),
        }
    }

    /// Remove an unprotected addon.
    pub fn remove(&self, key: AddonKey) -> Reply<Done> {
        match self {
            Self::Live(session, runtime) => {
                let session = session.clone();
                run(runtime, async move {
                    change(&session, async |session| session.remove(key).await).await
                })
            }
            Self::Fixture(state, runtime) => {
                let state = state.clone();
                run(runtime, async move {
                    pause().await;
                    let mut state = state.lock().unwrap_or_else(|p| p.into_inner());
                    state.rows.retain(|row| row.key != key);
                    Done {
                        result: Ok(()),
                        snapshot: Some(Self::fixture_snapshot(&state)),
                    }
                })
            }
        }
    }

    /// Persist a complete account order, moved from the one on screen.
    pub fn reorder(&self, from: Vec<AddonKey>, order: Vec<AddonKey>) -> Reply<Done> {
        match self {
            Self::Live(session, runtime) => {
                let session = session.clone();
                run(runtime, async move {
                    change(&session, async |session| {
                        session.reorder(&from, order).await
                    })
                    .await
                })
            }
            Self::Fixture(state, runtime) => {
                let state = state.clone();
                run(runtime, async move {
                    let mut state = state.lock().unwrap_or_else(|p| p.into_inner());
                    state
                        .rows
                        .sort_by_key(|row| order.iter().position(|key| key == &row.key));
                    Done {
                        result: Ok(()),
                        snapshot: Some(Self::fixture_snapshot(&state)),
                    }
                })
            }
        }
    }

    /// Persist the Film details source; `None` is Automatic.
    pub fn set_meta(&self, source: Option<AddonKey>) -> Reply<Done> {
        match self {
            Self::Live(session, runtime) => {
                let session = session.clone();
                run(runtime, async move {
                    let mut session = session.lock().await;
                    let result = session.set_meta_source(source).await.map_err(Into::into);
                    done(&mut session, result).await
                })
            }
            Self::Fixture(state, runtime) => {
                let state = state.clone();
                run(runtime, async move {
                    let mut state = state.lock().unwrap_or_else(|p| p.into_inner());
                    state.meta = source;
                    Done {
                        result: Ok(()),
                        snapshot: Some(Self::fixture_snapshot(&state)),
                    }
                })
            }
        }
    }

    /// The configuration page for the system browser. The URL may carry secrets.
    pub fn configure(&self, key: AddonKey) -> Reply<Option<Url>> {
        match self {
            Self::Live(session, runtime) => {
                let session = session.clone();
                run(runtime, async move {
                    session.lock().await.configure_url(&key).await
                })
            }
            Self::Fixture(_, runtime) => run(runtime, async {
                Url::parse("https://example.invalid/configure").ok()
            }),
        }
    }
}
