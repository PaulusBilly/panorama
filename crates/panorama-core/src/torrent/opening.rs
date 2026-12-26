use super::{
    CancellationToken, DiskError, TorrentError, TorrentSource, TorrentStream,
    cache::{BLOCK, Budget, Cache, Factory},
    directory::OwnedDir,
    lock,
    runtime::{Host, Shared, State},
    stream::{Entry, Playback},
};
use futures::FutureExt;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ListenerOptions, Session,
    SessionOptions, storage::StorageFactoryExt,
};
use std::{
    num::NonZeroU32,
    sync::{Arc, Mutex, atomic::Ordering},
};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt},
    time::{Instant, timeout_at},
};

/// The end of a file the anchor asks for: where MP4 keeps its index when it isn't at the
/// start, and MKV its cues. The player reads them to start such an MP4 and before its
/// first seek, a resume included; Nuvio fetches the same tail early.
pub(super) const TAIL: u64 = 8 * 1024 * 1024;

/// Where the anchor waits: librqbit fetches the 32 MiB ahead of every open stream, so an
/// anchor here asks for the tail and, once that has arrived, for nothing.
fn tail_start(size: u64) -> u64 {
    size.saturating_sub(TAIL)
}

async fn session(
    shared: &Shared,
    state: &mut State,
    dht: bool,
) -> Result<Arc<Session>, TorrentError> {
    let listener_in_use = [state.session.as_ref(), state.tracker_session.as_ref()]
        .into_iter()
        .flatten()
        .any(|session| session.listen_addr().is_some());
    let slot = if dht {
        &mut state.session
    } else {
        &mut state.tracker_session
    };
    if let Some(session) = slot.as_ref() {
        return Ok(session.clone());
    }
    let mut options = SessionOptions {
        dht: dht.then(|| DhtSessionConfig {
            persistence: None,
            ..Default::default()
        }),
        persistence: None,
        disable_local_service_discovery: true,
        ipv4_only: true,
        listen: shared
            .options
            .listen_port
            .filter(|_| !listener_in_use)
            .map(|port| ListenerOptions {
                listen_addr: ([0, 0, 0, 0], port).into(),
                ipv4_only: true,
                enable_upnp_port_forwarding: false,
                ..Default::default()
            }),
        peer_limit: shared.options.profile.peer_limit(),
        ratelimits: librqbit::limits::LimitsConfig {
            upload_bps: shared
                .options
                .upload_limit_bytes_per_sec
                .and_then(|limit| NonZeroU32::new(limit as u32)),
            download_bps: None,
        },
        cancellation_token: Some(shared.stop.child_token()),
        ..Default::default()
    };
    #[cfg(test)]
    if shared.network.offline {
        options.dht = (dht && shared.network.empty_dht).then(|| DhtSessionConfig {
            bootstrap_addrs: Some(shared.network.dht_bootstrap.clone()),
            port: None,
            persistence: None,
        });
        options.disable_trackers = !shared.network.trackers;
        if let Some(listener) = &mut options.listen {
            listener
                .listen_addr
                .set_ip(std::net::Ipv4Addr::LOCALHOST.into());
        }
    }
    #[cfg(not(test))]
    let _ = (&shared.network, &mut options);
    let session = Session::new_with_opts(shared.options.cache_dir.clone(), options)
        .await
        .map_err(|_| TorrentError::Engine)?;
    *slot = Some(session.clone());
    Ok(session)
}

pub(super) async fn open(
    shared: &Arc<Shared>,
    source: TorrentSource,
    host: std::sync::Weak<Host>,
    cancel: CancellationToken,
    started: Instant,
) -> Result<TorrentStream, TorrentError> {
    let metadata_deadline = started + shared.options.metadata_timeout;
    let payload_deadline = started + shared.options.no_peers_timeout;
    let initialization = {
        let mut initializations = lock(&shared.initializations);
        initializations.retain(|_, value| value.strong_count() > 0);
        if let Some(existing) = initializations
            .get(&source.hash)
            .and_then(std::sync::Weak::upgrade)
        {
            existing
        } else {
            let gate = Arc::new(tokio::sync::Mutex::new(()));
            initializations.insert(source.hash.clone(), Arc::downgrade(&gate));
            gate
        }
    };
    let _initialization = timeout_at(metadata_deadline, initialization.lock())
        .await
        .map_err(|_| TorrentError::MetadataTimeout)?;
    let (session, existing) = {
        let mut state = timeout_at(metadata_deadline, shared.state.lock())
            .await
            .map_err(|_| TorrentError::MetadataTimeout)?;
        let existing = state.torrents.get(&source.hash).cloned();
        let session = if let Some(entry) = &existing {
            entry.session.upgrade().ok_or(TorrentError::Cancelled)?
        } else {
            timeout_at(metadata_deadline, session(shared, &mut state, source.dht))
                .await
                .map_err(|_| TorrentError::MetadataTimeout)??
        };
        (session, existing)
    };
    let (entry, index, file_name, size) = if let Some(entry) = existing {
        entry.retry().await?;
        timeout_at(metadata_deadline, entry.torrent.wait_until_initialized())
            .await
            .map_err(|_| TorrentError::MetadataTimeout)?
            .map_err(|_| TorrentError::Engine)?;
        let metadata = entry
            .torrent
            .metadata
            .load_full()
            .ok_or(TorrentError::Engine)?;
        let files: Vec<_> = metadata
            .file_infos
            .iter()
            .map(|file| (file.relative_filename.clone(), file.len))
            .collect();
        let index = super::files::choose(&files, &source)?;
        let mut selected = lock(&entry.selected).clone();
        selected.insert(index);
        *lock(&entry.selected) = selected;
        (entry, index, display_name(&files[index].0), files[index].1)
    } else {
        let mut add_options = AddTorrentOptions {
            list_only: true,
            ..Default::default()
        };
        #[cfg(test)]
        {
            add_options.initial_peers = Some(shared.network.peers.clone());
        }
        #[cfg(not(test))]
        let _ = &mut add_options;
        let response = timeout_at(
            metadata_deadline,
            session.add_torrent(AddTorrent::from_url(source.magnet_uri()), Some(add_options)),
        )
        .await
        .map_err(|_| TorrentError::MetadataTimeout)?
        .map_err(|_| TorrentError::NoPeers)?;
        let AddTorrentResponse::ListOnly(list) = response else {
            return Err(TorrentError::Engine);
        };
        let files: Vec<_> = list
            .info
            .iter_file_details()
            .map(|file| (file.filename.to_pathbuf(), file.len))
            .collect();
        let index = super::files::choose(&files, &source)?;
        let size = files[index].1;
        // Made where the directory is, so an opener that goes away meanwhile still lets it go.
        let mut unclaimed = {
            let mut state = timeout_at(metadata_deadline, shared.state.lock())
                .await
                .map_err(|_| TorrentError::MetadataTimeout)?;
            make_room(shared, &mut state, size).await?;
            // Its directory has the same name.
            if let Some(job) = state.retiring.remove(&source.hash) {
                let _ = job.await;
            }
            let budget = shared.budget.clone();
            let directory = shared.directory.clone();
            let session = session.clone();
            let hash = list.info_hash;
            let name = source.hash.clone();
            tokio::task::spawn_blocking(move || {
                Unclaimed::new(session, hash, &directory, &name, budget)
            })
            .await
            .map_err(|_| TorrentError::Engine)??
        };
        let cache = unclaimed.cache.clone().ok_or(TorrentError::Engine)?;
        let torrent = timeout_at(
            metadata_deadline,
            session.add_torrent(
                AddTorrent::from_bytes(list.torrent_bytes),
                Some(AddTorrentOptions {
                    paused: true,
                    only_files: Some(vec![index]),
                    initial_peers: Some(list.seen_peers),
                    storage_factory: Some(Factory(cache.clone()).boxed()),
                    overwrite: true,
                    ..Default::default()
                }),
            ),
        )
        .await
        .map_err(|_| TorrentError::MetadataTimeout)?
        .map_err(|_| TorrentError::Engine)?
        .into_handle()
        .ok_or(TorrentError::Engine)?;
        let entry = Arc::new(Entry::new(torrent, session.clone(), cache, index));
        shared
            .state
            .lock()
            .await
            .torrents
            .insert(source.hash.clone(), entry.clone());
        unclaimed.cache = None;
        timeout_at(metadata_deadline, entry.torrent.wait_until_initialized())
            .await
            .map_err(|_| TorrentError::MetadataTimeout)?
            .map_err(|_| TorrentError::Engine)?;
        (entry, index, display_name(&files[index].0), size)
    };
    let mut reader = timeout_at(payload_deadline, entry.reader(index))
        .await
        .map_err(|_| TorrentError::NoPeers)??;
    let mut first = [0; 1];
    let result = timeout_at(payload_deadline, reader.inner.read_exact(&mut first)).await;
    let anchored = lock(&entry.anchor).as_ref().map(|anchor| anchor.index);
    if result.as_ref().is_ok_and(|read| read.is_ok()) && anchored != Some(index) {
        // It gives its stream permit back before the next one is asked for.
        lock(&entry.anchor).take();
        let mut stream: std::pin::Pin<Box<dyn super::stream::MediaRead>> = Box::pin(
            entry
                .torrent
                .clone()
                .stream(index)
                .await
                .map_err(|_| TorrentError::Engine)?,
        );
        // At byte 0 it only repeated what the player asks for anyway.
        let _ = stream
            .seek(std::io::SeekFrom::Start(tail_start(size)))
            .await;
        *lock(&entry.anchor) = Some(super::stream::Anchor {
            index,
            _stream: stream,
        });
    }
    drop(reader);
    entry.monitor(shared.options.no_peers_timeout).await;
    match result {
        Err(_) => return Err(entry.snapshot().error.unwrap_or(TorrentError::NoPeers)),
        Ok(Err(_)) => return Err(entry.snapshot().error.unwrap_or(TorrentError::Engine)),
        Ok(Ok(_)) => {}
    }
    let token = token()?;
    let playback = Arc::new(Playback {
        entry: entry.clone(),
        index,
        size,
        stop: cancel.child_token(),
        strained: tokio::sync::watch::channel(false).0,
    });
    lock(&entry.activity).opens += 1;
    lock(&shared.routes).insert(token.clone(), playback.clone());
    Ok(TorrentStream {
        url: format!("http://{}/torrent/{token}", shared.host),
        file_name,
        file_size: size,
        playback,
        token,
        host,
    })
}

/// Closed torrents kept paused for a quick reopen. Older ones are deleted as another opens, so
/// films opened one after another do not each keep their engine state until the host idles.
const KEEP_PAUSED: usize = 2;

/// Deletes closed torrents beyond the latest [`KEEP_PAUSED`], then as many more, oldest first,
/// as it takes to fit `size`. It waits for blocks to be deleted only when it needs their room.
async fn make_room(shared: &Shared, state: &mut State, size: u64) -> Result<(), TorrentError> {
    let required = size
        .clamp(BLOCK, 32 * 1024 * 1024)
        .min(shared.options.max_cache_bytes);
    let mut inactive: Vec<_> = state
        .torrents
        .iter()
        .filter_map(|(hash, entry)| {
            let activity = lock(&entry.activity);
            (activity.opens == 0
                && entry.readers.load(Ordering::Acquire) == 0
                && !lock(&shared.initializations)
                    .get(hash)
                    .is_some_and(|gate| gate.strong_count() > 0))
            .then_some((hash.clone(), activity.last_used))
        })
        .collect();
    inactive.sort_by_key(|(_, last)| *last);
    let surplus = inactive.len().saturating_sub(KEEP_PAUSED);
    let mut oldest = inactive.into_iter().map(|(hash, _)| hash);
    for hash in oldest.by_ref().take(surplus) {
        forget(state, hash).await?;
    }
    loop {
        match check_room(shared, required).await {
            Err(TorrentError::Disk(DiskError::Full)) => {}
            result => return result,
        }
        if !state.retired().await {
            let hash = oldest.next().ok_or(TorrentError::Disk(DiskError::Full))?;
            forget(state, hash).await?;
        }
    }
}

/// A torrent on its way into the engine. Given up before it is listed, by a failure or by its
/// opener going away, it leaves with its directory: one left behind would keep the same torrent
/// from opening again.
struct Unclaimed {
    session: Arc<Session>,
    hash: librqbit::dht::Id20,
    /// `None` once the torrent is listed.
    cache: Option<Arc<Cache>>,
}

impl Unclaimed {
    /// Makes the directory `name` the torrent is kept in. Blocking.
    fn new(
        session: Arc<Session>,
        hash: librqbit::dht::Id20,
        directory: &OwnedDir,
        name: &str,
        budget: Arc<Mutex<Budget>>,
    ) -> Result<Self, TorrentError> {
        let cache = Cache::in_directory(directory.child(name)?, budget);
        Ok(Self {
            session,
            hash,
            cache: Some(cache),
        })
    }
}

impl Drop for Unclaimed {
    fn drop(&mut self) {
        let Some(cache) = self.cache.take() else {
            return;
        };
        // It waits for nothing in a session that saves nothing, and has yet to download anything.
        let _ = self
            .session
            .delete(librqbit::api::TorrentIdOrHash::Hash(self.hash), false)
            .now_or_never();
        let _ = cache.retire();
    }
}

/// Takes a closed torrent out of the engine and begins to delete its blocks.
async fn forget(state: &mut State, hash: String) -> Result<(), TorrentError> {
    if let Some(entry) = state.torrents.remove(&hash) {
        session_delete(&entry).await?;
        let job = tokio::task::spawn_blocking(move || {
            // What it fails to delete goes with the session's directory.
            let _ = entry.cache.retire();
        });
        state.retiring.insert(hash, job);
    }
    Ok(())
}

async fn check_room(shared: &Shared, required: u64) -> Result<(), TorrentError> {
    let budget = shared.budget.clone();
    let path = shared.options.cache_dir.clone();
    tokio::task::spawn_blocking(move || {
        let budget = lock(&budget);
        if required > budget.limit.saturating_sub(budget.used) {
            return Err(TorrentError::Disk(DiskError::Full));
        }
        budget.available(&path, required)
    })
    .await
    .map_err(|_| TorrentError::Engine)?
}

async fn session_delete(entry: &Entry) -> Result<(), TorrentError> {
    entry
        .session
        .upgrade()
        .ok_or(TorrentError::Cancelled)?
        .delete(
            librqbit::api::TorrentIdOrHash::Id(entry.torrent.id()),
            false,
        )
        .await
        .map_err(|_| TorrentError::Engine)
}

fn display_name(path: &std::path::Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}
fn token() -> Result<String, TorrentError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| TorrentError::Engine)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture::Swarm;
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_torrent_given_up_while_it_opens_can_be_opened_again() {
        let swarm = Swarm::new().await;
        swarm.video("film.mp4", 64 * 1024).await;
        let listed = || {
            swarm.seeder.with_torrents(|torrents| {
                torrents
                    .map(|(_, torrent)| torrent.info_hash())
                    .collect::<Vec<_>>()
            })
        };
        let hash = listed()[0];
        let directory = Arc::new(OwnedDir::create(&swarm.dir.path().join("cache")).unwrap());
        let name = hash.as_string();
        let budget = Budget::new(swarm.dir.path(), BLOCK).unwrap();
        let session = swarm.seeder.clone();
        let opening = tokio::task::spawn_blocking({
            let (directory, name) = (directory.clone(), name.clone());
            move || Unclaimed::new(session, hash, &directory, &name, budget).unwrap()
        });
        // Its opener goes away while the directory is made.
        drop(opening);
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !listed().is_empty() || directory.child(&name).is_err() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("its directory is let go");
    }
}
