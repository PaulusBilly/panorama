use super::{
    TorrentError, TorrentOptions,
    cache::{Budget, is_roomy},
    directory::{OwnedDir, Sweep},
    lock, server,
    stream::{Entry, Playback},
};
use librqbit::Session;
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    runtime::{Builder, Handle},
    sync::{Notify, oneshot},
    task::JoinHandle,
    time::Instant,
};
use tokio_util::sync::CancellationToken;

thread_local! {
    static QUIET: RefCell<Option<tracing::dispatcher::DefaultGuard>> = const { RefCell::new(None) };
}

#[derive(Clone, Default)]
pub(super) struct Network {
    #[cfg(test)]
    pub offline: bool,
    #[cfg(test)]
    pub peers: Vec<std::net::SocketAddr>,
    #[cfg(test)]
    pub empty_dht: bool,
    #[cfg(test)]
    pub dht_bootstrap: Vec<String>,
    #[cfg(test)]
    pub trackers: bool,
}

pub(super) struct State {
    pub session: Option<Arc<Session>>,
    pub tracker_session: Option<Arc<Session>>,
    pub torrents: HashMap<String, Arc<Entry>>,
    /// Closed torrents whose blocks are being deleted, by hash.
    pub retiring: HashMap<String, JoinHandle<()>>,
    pub idle_since: Instant,
}

impl State {
    /// Waits until the blocks of all closed torrents are gone. Returns whether any were left.
    pub async fn retired(&mut self) -> bool {
        let jobs = std::mem::take(&mut self.retiring);
        let any = !jobs.is_empty();
        for job in jobs.into_values() {
            let _ = job.await;
        }
        any
    }
}

pub(super) struct Shared {
    pub options: TorrentOptions,
    pub network: Network,
    pub stop: CancellationToken,
    pub state: tokio::sync::Mutex<State>,
    pub routes: Mutex<HashMap<String, Arc<Playback>>>,
    pub budget: Arc<Mutex<Budget>>,
    pub directory: Arc<OwnedDir>,
    pub initializations: Mutex<HashMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>>,
    pub host: String,
    pub operations: AtomicUsize,
    pub accepting: Mutex<bool>,
    /// Something is about to be opened, so the next look can't wait for its turn.
    pub wake: Notify,
    #[cfg(test)]
    pub looks: AtomicUsize,
}

/// How often streams are looked after while one is open or opening.
const LIVELY: Duration = Duration::from_millis(50);
/// The same once every torrent is paused and nothing but the idle stop is left to happen.
const IDLE: Duration = Duration::from_secs(5);

impl Shared {
    /// How long until the streams need looking after again, unless [`Self::wake`] says sooner.
    fn rest(&self) -> Duration {
        if self.operations.load(Ordering::Acquire) > 0 || !lock(&self.routes).is_empty() {
            return LIVELY;
        }
        let Ok(state) = self.state.try_lock() else {
            return LIVELY;
        };
        if state.torrents.values().any(|entry| entry.lively()) {
            return LIVELY;
        }
        let left = (self.options.idle_stop_after).saturating_sub(state.idle_since.elapsed());
        left.clamp(LIVELY, IDLE)
    }

    pub async fn release(&self, token: &str) {
        let playback = lock(&self.routes).remove(token);
        if let Some(playback) = playback {
            playback.stop.cancel();
            {
                let mut activity = lock(&playback.entry.activity);
                activity.opens = activity.opens.saturating_sub(1);
                activity.last_used = Instant::now();
            }
            let _guard = playback.entry.control.lock().await;
            let no_opens = lock(&playback.entry.activity).opens == 0;
            if no_opens {
                lock(&playback.entry.activity).unplayed();
            }
            let inactive = no_opens && self.operations.load(Ordering::Acquire) == 0;
            if inactive {
                lock(&playback.entry.anchor).take();
                playback.entry.snapshot();
                if let Some(session) = playback.entry.session.upgrade() {
                    let _ = session.pause(&playback.entry.torrent).await;
                }
            }
            drop(_guard);
            if inactive {
                let _ = tokio::time::timeout(Duration::from_millis(500), async {
                    while playback.entry.readers.load(Ordering::Acquire) > 0 {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await;
            }
            if let Ok(mut state) = self.state.try_lock()
                && lock(&self.routes).is_empty()
            {
                state.idle_since = Instant::now();
            }
        }
    }
}

pub(super) type OwnerThread = Arc<Mutex<Option<std::thread::JoinHandle<Result<(), TorrentError>>>>>;

pub(super) struct Host {
    pub handle: Handle,
    pub shared: Arc<Shared>,
    pub completion: tokio::sync::Mutex<Option<JoinHandle<Result<(), TorrentError>>>>,
    thread: OwnerThread,
    outcome: Mutex<Option<Result<(), TorrentError>>>,
}

impl Host {
    pub async fn start(
        options: TorrentOptions,
        network: Network,
        starts: &Mutex<Vec<OwnerThread>>,
    ) -> Result<Arc<Self>, TorrentError> {
        let (sender, receiver) = oneshot::channel();
        let mut startup = Startup(Some(CancellationToken::new()));
        let stop = startup.0.as_ref().ok_or(TorrentError::Engine)?.clone();
        let thread = std::thread::Builder::new()
            .name("panorama-torrent".into())
            .spawn(move || {
                let mut sender = Some(sender);
                let quiet = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
                let _guard = tracing::dispatcher::set_default(&quiet);
                let runtime = Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .on_thread_start(|| {
                        let dispatch =
                            tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
                        QUIET.with(|quiet| {
                            *quiet.borrow_mut() = Some(tracing::dispatcher::set_default(&dispatch))
                        });
                    })
                    .build()
                    .map_err(|_| TorrentError::Engine)?;
                let result = runtime.block_on(async {
                    let sweep = if is_roomy(&options.cache_dir, options.max_cache_bytes) {
                        Sweep::Beside
                    } else {
                        Sweep::First
                    };
                    let directory = Arc::new(OwnedDir::create_session(&options.cache_dir, sweep)?);
                    let mut options = options;
                    options.cache_dir = directory.path.clone();
                    let setup = async {
                        let budget = Budget::new(&options.cache_dir, options.max_cache_bytes)?;
                        let (listener, host) = crate::loopback::bind()
                            .await
                            .map_err(|_| TorrentError::Engine)?;
                        let shared = Arc::new(Shared {
                            options: options.clone(),
                            network,
                            stop,
                            state: tokio::sync::Mutex::new(State {
                                session: None,
                                tracker_session: None,
                                torrents: HashMap::new(),
                                retiring: HashMap::new(),
                                idle_since: Instant::now(),
                            }),
                            routes: Mutex::new(HashMap::new()),
                            budget,
                            directory: directory.clone(),
                            initializations: Mutex::new(HashMap::new()),
                            host,
                            operations: AtomicUsize::new(0),
                            accepting: Mutex::new(true),
                            wake: Notify::new(),
                            #[cfg(test)]
                            looks: AtomicUsize::new(0),
                        });
                        if sender
                            .take()
                            .ok_or(TorrentError::Engine)?
                            .send(Ok((runtime.handle().clone(), shared.clone())))
                            .is_err()
                        {
                            shared.stop.cancel();
                        }
                        run(listener, shared).await
                    }
                    .await;
                    let removed = directory.remove();
                    setup.and(removed)
                });
                if let Some(sender) = sender {
                    let error = result
                        .as_ref()
                        .err()
                        .copied()
                        .unwrap_or(TorrentError::Engine);
                    let _ = sender.send(Err(error));
                }
                runtime.shutdown_timeout(Duration::from_secs(2));
                result
            })
            .map_err(|_| TorrentError::Engine)?;
        let thread = Arc::new(Mutex::new(Some(thread)));
        {
            let mut starts = lock(starts);
            starts.retain(|thread| lock(thread).is_some());
            starts.push(thread.clone());
        }
        let (handle, shared) = receiver.await.map_err(|_| TorrentError::Engine)??;
        startup.0.take();
        Ok(Arc::new(Self {
            handle,
            shared,
            completion: tokio::sync::Mutex::new(None),
            thread,
            outcome: Mutex::new(None),
        }))
    }

    pub async fn shutdown(&self) -> Result<(), TorrentError> {
        self.shared.stop.cancel();
        let mut completion = self.completion.lock().await;
        if completion.is_none()
            && let Some(thread) = lock(&self.thread).take()
        {
            *completion = Some(tokio::task::spawn_blocking(move || {
                thread.join().unwrap_or(Err(TorrentError::Engine))
            }));
        }
        if let Some(task) = completion.as_mut() {
            let result = task.await.unwrap_or(Err(TorrentError::Engine));
            completion.take();
            *lock(&self.outcome) = Some(result);
        }
        lock(&self.outcome).unwrap_or(Ok(()))
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.shared.stop.cancel();
    }
}

struct Startup(Option<CancellationToken>);
impl Drop for Startup {
    fn drop(&mut self) {
        if let Some(stop) = &self.0 {
            stop.cancel();
        }
    }
}

async fn run(listener: tokio::net::TcpListener, shared: Arc<Shared>) -> Result<(), TorrentError> {
    let mut server = tokio::spawn(server::accept(listener, shared.clone()));
    let mut pause = Duration::ZERO;
    loop {
        let due = async {
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                () = shared.wake.notified() => {}
            }
        };
        tokio::select! {
            biased;
            _ = shared.stop.cancelled() => break,
            () = due => {
                #[cfg(test)]
                shared.looks.fetch_add(1, Ordering::Relaxed);
                let expired: Vec<_> = lock(&shared.routes).iter().filter(|(_, stream)| stream.stop.is_cancelled()).map(|(token, _)| token.clone()).collect();
                for token in expired { shared.release(&token).await; }
                let entries: Vec<_> = lock(&shared.routes).values().map(|playback| playback.entry.clone()).collect();
                for entry in entries { entry.monitor(shared.options.no_peers_timeout).await; }
                let entries = shared.state.try_lock().ok().map(|state|
                    state.torrents.values().cloned().collect::<Vec<_>>()).unwrap_or_default();
                for entry in entries { entry.monitor(shared.options.no_peers_timeout).await; }
                if let Ok(state) = shared.state.try_lock() {
                    let mut accepting = lock(&shared.accepting);
                    if shared.operations.load(Ordering::Acquire) == 0 && lock(&shared.routes).is_empty()
                        && state.idle_since.elapsed() >= shared.options.idle_stop_after {
                        *accepting = false;
                        shared.stop.cancel();
                    }
                }
                pause = shared.rest();
            }
            _ = &mut server => { shared.stop.cancel(); break; }
        }
    }
    for playback in lock(&shared.routes).values() {
        playback.stop.cancel();
    }
    if !server.is_finished() {
        let _ = (&mut server).await;
    }
    let mut state = shared.state.lock().await;
    state.retired().await;
    lock(&shared.routes).clear();
    let sessions: Vec<_> = [state.session.take(), state.tracker_session.take()]
        .into_iter()
        .flatten()
        .collect();
    // Not `Session::stop`, which does this and then sleeps a second in the hope that its tasks end
    // by then. Retiring a cache waits for the block being read or written and refuses the rest, and
    // the tasks end with this runtime.
    for session in &sessions {
        for torrent in session.with_torrents(|torrents| {
            torrents
                .map(|(_, torrent)| torrent.clone())
                .collect::<Vec<_>>()
        }) {
            let _ = session.pause(&torrent).await;
        }
        session.cancellation_token().cancel();
    }
    for entry in state.torrents.values() {
        entry.cache.retire()?;
    }
    state.torrents.clear();
    Ok(())
}
