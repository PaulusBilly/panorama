//! What helpers are worth: a host streams one file to friends on this machine, once sending every
//! copy itself and once with friends passing chunks on. Uploads are capped to act like homes.
//! Nothing leaves 127.0.0.1, so this measures scheduling, not anyone's connection.
//!
//! cargo run --release -p panorama-core --example party_media_bench -- [names to run]
use anyhow::{Context, Result, ensure};
use futures::StreamExt;
use http::{HeaderMap, Method, header};
use panorama_core::{
    media::fetch::{FetchRequest, MediaFetch},
    party::{
        ConnId,
        media::{
            CHUNK, GuestMedia, HostMedia, MediaDown, MediaNetwork, Permissions, SharedFile, Uploads,
        },
    },
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::Write,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::mpsc,
    task::JoinSet,
    time::{Instant, sleep, timeout},
};

const MBPS: u64 = 1_000_000 / 8;
/// The film, played at four times the speed of a 10 Mbps one so a run stays short.
const FILM: u64 = 40 * MBPS;
const PLAYS: Duration = Duration::from_secs(6);
/// Enough for the host to send two and a half copies.
const HOST_UP: u64 = 100 * MBPS;
const GUEST_UP: u64 = 60 * MBPS;
/// A player starts, and starts again after a stall, with this much loaded.
const STARTS_WITH: f64 = 0.5;
const AHEAD: usize = 4;

#[derive(Clone, Copy, PartialEq)]
enum Trouble {
    None,
    /// One helper leaves midway.
    Leaves,
    /// One helper can only send a tenth of what the others can.
    Slow,
    /// Everyone jumps to the last third together.
    Seek,
}

struct Seen {
    first: Duration,
    stalls: usize,
    stalled: Duration,
}

#[tokio::main]
async fn main() -> Result<()> {
    let only: Vec<String> = std::env::args().skip(1).collect();
    let len = (FILM as f64 * PLAYS.as_secs_f64()) as usize;
    let film: Arc<Vec<u8>> = Arc::new(
        (0..len as u64 / 8 + 1)
            .flat_map(|word| (word.wrapping_mul(0x9e37_79b9_7f4a_7c15)).to_le_bytes())
            .take(len)
            .collect(),
    );
    let mut file = tempfile_in_target()?;
    file.1.write_all(&film)?;
    println!(
        "{} MB film at {} Mbps, host sends at most {} Mbps, each friend {}",
        len / 1_000_000,
        FILM / MBPS,
        HOST_UP / MBPS,
        GUEST_UP / MBPS
    );
    println!(
        "{:32} {:>10} {:>10} {:>10} {:>12} {:>8}",
        "viewers, host among them", "host sent", "most sent", "wasted", "first frame", "stalls"
    );
    for (viewers, helps, trouble) in [
        (3, false, Trouble::None),
        (3, true, Trouble::None),
        (5, false, Trouble::None),
        (5, true, Trouble::None),
        (8, true, Trouble::None),
        (5, true, Trouble::Leaves),
        (5, true, Trouble::Slow),
        (5, true, Trouble::Seek),
    ] {
        let name = name(viewers, helps, trouble);
        if only.is_empty() || only.contains(&name) {
            run(&file.0, &film, &name, viewers, helps, trouble).await?;
        }
    }
    std::fs::remove_file(&file.0)?;
    Ok(())
}

fn tempfile_in_target() -> Result<(std::path::PathBuf, std::fs::File)> {
    let path = std::env::temp_dir().join(format!("party-media-bench-{}", std::process::id()));
    let file = std::fs::File::create_new(&path)?;
    Ok((path, file))
}

fn name(viewers: u32, helps: bool, trouble: Trouble) -> String {
    format!(
        "{viewers} {}{}",
        if helps {
            "with helpers"
        } else {
            "host sends all"
        },
        match trouble {
            Trouble::None => "",
            Trouble::Leaves => ", one leaves",
            Trouble::Slow => ", one slow",
            Trouble::Seek => ", all seek",
        }
    )
}

async fn run(
    path: &std::path::Path,
    film: &Arc<Vec<u8>>,
    name: &str,
    viewers: u32,
    helps: bool,
    trouble: Trouble,
) -> Result<()> {
    let shared = SharedFile::open(path)?;
    let (out, mut sends) = mpsc::unbounded_channel::<(ConnId, MediaDown)>();
    let host = Arc::new(
        HostMedia::start(shared, MediaNetwork::Loopback, Permissions::default(), out).await?,
    );
    host.set_limit(Some(HOST_UP));
    let guests: Arc<Mutex<BTreeMap<u32, Arc<GuestMedia>>>> = Arc::default();
    let mut tasks = JoinSet::new();
    let inboxes = guests.clone();
    tasks.spawn(async move {
        while let Some((conn, msg)) = sends.recv().await {
            while !inboxes.lock().unwrap().contains_key(&conn.0) {
                sleep(Duration::from_millis(1)).await;
            }
            inboxes.lock().unwrap()[&conn.0].message(msg);
        }
    });
    for id in 1..viewers {
        host.joined(ConnId(id), id, id.to_string());
        let (up, mut asks) = mpsc::unbounded_channel();
        let to = host.clone();
        tasks.spawn(async move {
            while let Some(msg) = asks.recv().await {
                to.message(ConnId(id), &msg);
            }
        });
        let slow = trouble == Trouble::Slow && id == 1;
        let uploads = Uploads {
            helps,
            limit: Some(if slow { GUEST_UP / 10 } else { GUEST_UP }),
        };
        let guest = GuestMedia::start(host.info(), id, uploads, MediaNetwork::Loopback, up).await?;
        guests.lock().unwrap().insert(id, Arc::new(guest));
    }
    let linked = async {
        while host
            .viewers()
            .iter()
            .filter(|v| v.streams && v.helps == helps)
            .count()
            < viewers as usize - 1
            || !guests
                .lock()
                .unwrap()
                .values()
                .all(|guest| guest.reachable())
        {
            sleep(Duration::from_millis(20)).await;
        }
        // Friends still have to reach each other.
        sleep(Duration::from_millis(1_500)).await;
    };
    timeout(Duration::from_secs(20), linked)
        .await
        .context("the party never linked up")?;

    let everyone = guests.lock().unwrap().clone();
    let mut players = JoinSet::new();
    for (id, guest) in everyone.clone() {
        let leaves = trouble == Trouble::Leaves && id == 1;
        let film = film.clone();
        players.spawn(async move {
            if leaves {
                let _ = timeout(PLAYS / 3, play(&guest, &film, false)).await;
                guest.close().await;
                return Ok(None);
            }
            play(&guest, &film, trouble == Trouble::Seek)
                .await
                .map(Some)
        });
    }
    let mut seen = Vec::new();
    while let Some(player) = players.join_next().await {
        seen.extend(player??);
    }
    let copies = |bytes: u64| bytes as f64 / film.len() as f64;
    let most = everyone.values().map(|guest| guest.transfers().sent).max();
    let wasted = everyone
        .values()
        .map(|guest| guest.transfers().wasted)
        .sum();
    let rejected: u64 = everyone
        .values()
        .map(|guest| guest.transfers().rejected)
        .sum();
    ensure!(rejected == 0, "a chunk failed its digest");
    let first = seen.iter().map(|seen| seen.first).max().unwrap_or_default();
    println!(
        "{name:32} {:>8.2} x {:>8.2} x {:>8.2} x {:>9} ms {:>3} {:>4.1} s",
        copies(host.transfers().sent),
        copies(most.unwrap_or_default()),
        copies(wasted),
        first.as_millis(),
        seen.iter().map(|seen| seen.stalls).sum::<usize>(),
        seen.iter()
            .map(|seen| seen.stalled)
            .sum::<Duration>()
            .as_secs_f64(),
    );
    for guest in everyone.values() {
        guest.close().await;
    }
    host.close().await;
    Ok(())
}

/// Loads ahead and plays in real time, counting each time the picture has nothing left to show.
/// Every byte is compared with the film.
async fn play(guest: &GuestMedia, film: &Arc<Vec<u8>>, seeks: bool) -> Result<Seen> {
    let chunks = film.len().div_ceil(CHUNK as usize);
    let started = Instant::now();
    let mut seen = Seen {
        first: Duration::ZERO,
        stalls: 0,
        stalled: Duration::ZERO,
    };
    // Two parts, with a jump between them when this one seeks.
    let (stop, go_on) = if seeks {
        (chunks / 3, chunks * 2 / 3)
    } else {
        (chunks, chunks)
    };
    for section in [0..stop, go_on..chunks] {
        let from = section.start * CHUNK as usize;
        let to = film.len().min(section.end * CHUNK as usize);
        let mut loading =
            futures::stream::iter(section.map(|index| load(guest, film, index))).buffered(AHEAD);
        let (mut loaded, mut played) = (from as f64, from as f64);
        let mut playing = false;
        let mut waits_since = Instant::now();
        let mut at = Instant::now();
        while played < to as f64 {
            if loaded < to as f64 {
                tokio::select! {
                    Some(len) = loading.next() => loaded += len? as f64,
                    () = sleep(Duration::from_millis(5)) => {}
                }
            } else {
                sleep(Duration::from_millis(5)).await;
            }
            let now = Instant::now();
            if playing {
                played = (played + (now - at).as_secs_f64() * FILM as f64).min(loaded);
            }
            at = now;
            let ahead = (loaded - played) / FILM as f64;
            guest.set_loaded(Duration::from_secs_f64(ahead));
            if playing && ahead <= 0.0 && loaded < to as f64 {
                playing = false;
                seen.stalls += 1;
                waits_since = now;
            } else if !playing && (ahead >= STARTS_WITH || loaded >= to as f64) {
                playing = true;
                if seen.first.is_zero() {
                    seen.first = started.elapsed();
                } else {
                    seen.stalled += now - waits_since;
                }
            }
        }
    }
    Ok(seen)
}

async fn load(guest: &GuestMedia, film: &Arc<Vec<u8>>, index: usize) -> Result<usize> {
    let from = index * CHUNK as usize;
    let to = film.len().min(from + CHUNK as usize);
    let fetch = guest.fetch();
    let mut headers = HeaderMap::new();
    headers.insert(header::RANGE, format!("bytes={from}-{}", to - 1).parse()?);
    let request = FetchRequest {
        method: Method::GET,
        headers,
    };
    let mut body = fetch.fetch(fetch.source(), request).await?.body;
    let mut hash = Sha256::new();
    while let Some(part) = body.next().await {
        hash.update(&part?);
    }
    let film = film.clone();
    let expected = tokio::task::spawn_blocking(move || Sha256::digest(&film[from..to])).await?;
    ensure!(hash.finalize() == expected, "chunk {index} is wrong");
    Ok(to - from)
}
