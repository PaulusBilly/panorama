//! Drives Panorama's `TorrentEngine` exactly as the app opens a stream, and reports its counters.
//!
//! Peers come from a loopback HTTP tracker named in the source (`tracker:` entries turn DHT off in
//! `TorrentSource`, and the app's session has no listener, LSD or UPnP), so nothing leaves the
//! machine. stdout: one JSON object per line. stdin: `close` (the player stopped) or `quit`.
use panorama_core::torrent::{CancellationToken, TorrentEngine, TorrentOptions, TorrentSource};
use serde_json::json;
use std::{path::PathBuf, time::Instant};
use tokio::io::{AsyncBufReadExt, BufReader};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Ok(path) = std::env::var("RQBIT_TRACE") {
        let file = std::fs::File::create(path).unwrap();
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new(
                std::env::var("RQBIT_FILTER").unwrap_or_else(|_| "librqbit=debug,panorama_core=debug".into()),
            ))
            .with_writer(std::sync::Mutex::new(file))
            .with_ansi(false)
            .init();
    }
    let args: Vec<String> = std::env::args().collect();
    let (hash, tracker, cache) = (&args[1], &args[2], PathBuf::from(&args[3]));
    let started = Instant::now();
    let engine = TorrentEngine::new(TorrentOptions {
        cache_dir: cache,
        // App defaults otherwise: default profile, 1 MiB/s upload cap, no listener.
        ..Default::default()
    });
    let source = TorrentSource::from_stream(hash, None, &[format!("tracker:{tracker}")]).unwrap();
    let stream = match engine.open(source, CancellationToken::new()).await {
        Ok(stream) => stream,
        Err(error) => {
            println!("{}", json!({"event": "error", "error": error.to_string()}));
            return;
        }
    };
    println!(
        "{}",
        json!({"event": "ready", "url": stream.url, "size": stream.file_size,
               "open_ms": started.elapsed().as_millis() as u64})
    );
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut ticks = tokio::time::interval(std::time::Duration::from_millis(200));
    loop {
        tokio::select! {
            _ = ticks.tick() => {
                let s = stream.stats();
                println!("{}", json!({"event": "stats", "t": started.elapsed().as_secs_f64(),
                    "downloaded": s.downloaded_bytes, "verified": s.verified_bytes,
                    "peers": s.peers_live, "dl_bps": s.download_bps,
                    "error": s.error.map(|e| e.to_string())}));
            }
            line = lines.next_line() => match line.ok().flatten().as_deref() {
                Some("close") => {
                    stream.close().await.ok();
                    println!("{}", json!({"event": "closed", "t": started.elapsed().as_secs_f64()}));
                }
                _ => break,
            },
        }
    }
    stream.close().await.ok();
    engine.shutdown().await.ok();
}
