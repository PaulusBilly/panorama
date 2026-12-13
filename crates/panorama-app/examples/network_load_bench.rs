//! Plays a film over a simulated home connection that a game, a watch party and Panorama's own
//! requests share, and measures all of them at once.
//!
//! Every trial runs in a fresh child process, which holds the film's server, the simulated
//! link (`panorama-core/tests/support/link.rs`), a 60 Hz request-and-answer stream shaped like
//! a game's, a real party endpoint and an iroh echo at the far end, real reqwest downloads admitted by
//! `panorama_core::net`, and a null-output libmpv reading through the real media proxy, or
//! directly. Nothing leaves this computer.
//!
//! A variant is `<path>:<download>:<scheduler>`: `chunked` (Standard), `adaptive` (Efficiency)
//! or `direct`; `uncapped`, `one` (a single connection) or `paced`; scheduler `on` or `off`.
//! `idle` is the link with no film and nothing else on it.
//!
//! macOS only. Run from the repository root:
//!
//! ```sh
//! PANORAMA_LIBMPV_DIR=$PWD/target/libmpv cargo run -j2 --release -p panorama-app \
//!     --example network_load_bench -- --trials 3 --out results.jsonl
//! ```
//!
//! Options: `--trials N`, `--variants a,b`, `--scenario load|dip`, `--mbps R` (50),
//! `--queue MS` (100), `--out FILE` (raw results, one JSON object a line).

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("network_load_bench runs on macOS only");
    std::process::exit(2);
}

#[cfg(target_os = "macos")]
#[path = "../../panorama-core/tests/support/link.rs"]
mod link;

#[cfg(target_os = "macos")]
fn main() {
    bench::main();
}

#[cfg(target_os = "macos")]
mod bench {
    use crate::link::Link;
    use futures::{StreamExt, future::BoxFuture};
    use panorama_core::{
        media::{
            MediaError, direct,
            fetch::{FetchRequest, FetchResponse, MediaFetch, MediaSource},
            policy::BufferingSample,
            proxy::{HttpTransfer, MediaProxy, ProxyOptions},
        },
        net::{Class, Need, Network, Play, Priority},
        party::transport::{self, PartyEndpoint, PartySecret},
    };
    use panorama_mpv::{Mpv, PlayerEvent, PlayerOptions, SeekMode};
    use serde_json::{Value, json};
    use std::{
        io::Write,
        net::SocketAddr,
        path::{Path, PathBuf},
        process::Command,
        sync::{
            Arc, Mutex,
            atomic::{AtomicU64, Ordering},
        },
        time::{Duration, Instant},
    };
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::{TcpListener, TcpStream, UdpSocket},
        sync::Semaphore,
    };

    const DELAY: Duration = Duration::from_millis(20);
    const FPS: f64 = 24.0;
    const WIDTH: usize = 192;
    const HEIGHT: usize = 144;
    /// An 8 Mbps film.
    const FRAME: usize = 6 + WIDTH * HEIGHT * 3 / 2;
    const SECONDS: f64 = 360.0;
    /// Frames generated; the film repeats them.
    const LOOP: usize = 240;
    /// When the user opens other pages: as the film starts, plays, and seeks.
    const BURSTS: [f64; 3] = [0.1, 30.0, 50.1];
    const SEEK_FORWARD: (f64, f64) = (50.0, 200.0);
    const SEEK_BACK: (f64, f64) = (65.0, 130.0);
    const END: f64 = 80.0;
    /// In the `dip` scenario the link falls to 2 Mbps for these seconds.
    const DIP: (f64, f64) = (40.0, 65.0);
    const VARIANTS: &str = "idle,chunked:uncapped:off,chunked:uncapped:on,chunked:one:on,chunked:paced:on,adaptive:uncapped:off,adaptive:uncapped:on,adaptive:one:on,adaptive:paced:on,direct:uncapped:off,direct:uncapped:on";

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.first().map(String::as_str) == Some("--child") {
            return child(&args[1..]);
        }
        let value = |name: &str, default: &str| {
            args.iter()
                .position(|arg| arg == name)
                .and_then(|at| args.get(at + 1))
                .cloned()
                .unwrap_or_else(|| default.to_owned())
        };
        assert!(
            std::env::var_os("PANORAMA_LIBMPV_DIR").is_some(),
            "set PANORAMA_LIBMPV_DIR to the staged libmpv"
        );
        let trials: usize = value("--trials", "3").parse().expect("--trials");
        let (mbps, queue) = (value("--mbps", "50"), value("--queue", "100"));
        let scenario = value("--scenario", "load");
        let variants = value("--variants", VARIANTS);
        let variants: Vec<&str> = variants.split(',').collect();
        let out = value("--out", "");
        let mut raw = (!out.is_empty()).then(|| std::fs::File::create(&out).unwrap());
        println!(
            "{scenario}: {mbps} Mbps down, {} ms round trip, {queue} ms queue; {:.1} Mbps film; {trials} trials",
            2 * DELAY.as_millis(),
            FRAME as f64 * FPS * 8.0 / 1e6
        );
        let mut rows = Vec::<(String, Value)>::new();
        for trial in 0..trials {
            // Rotated, so drift over the run touches every variant alike.
            for variant in variants.iter().cycle().skip(trial).take(variants.len()) {
                let cache =
                    std::env::temp_dir().join(format!("panorama-load-{}", std::process::id()));
                let output = Command::new(std::env::current_exe().unwrap())
                    .args(["--child", variant, &scenario, &mbps, &queue])
                    .arg(&cache)
                    .output()
                    .unwrap();
                let _ = std::fs::remove_dir_all(&cache);
                let result = String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .find_map(|line| line.strip_prefix("RESULT "))
                    .and_then(|line| serde_json::from_str::<Value>(line).ok());
                let Some(result) = result else {
                    eprintln!(
                        "{variant} trial {trial} failed:\n{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    std::process::exit(1);
                };
                println!(
                    "{variant} trial {trial} done, party path {}",
                    result["party_path"]
                );
                if let Some(raw) = &mut raw {
                    writeln!(raw, "{}", json!({"variant": variant, "scenario": scenario, "trial": trial, "result": result})).unwrap();
                }
                rows.push(((*variant).to_owned(), result));
            }
        }
        summarize(&variants, &rows);
    }

    fn summarize(variants: &[&str], rows: &[(String, Value)]) {
        let Some(keys) = rows
            .iter()
            .map(|(_, row)| row.as_object().unwrap())
            .max_by_key(|row| row.len())
        else {
            return;
        };
        println!("\nmedian [min–max]");
        print!("| metric |");
        for variant in variants {
            print!(" {variant} |");
        }
        println!("\n|---|{}", "---|".repeat(variants.len()));
        for key in keys.keys() {
            if key == "buffer_by_second" || key == "party_path" {
                continue;
            }
            print!("| {key} |");
            for variant in variants {
                let mut values: Vec<f64> = rows
                    .iter()
                    .filter(|(name, _)| name == variant)
                    .filter_map(|(_, row)| row[key].as_f64())
                    .collect();
                values.sort_by(f64::total_cmp);
                match values.as_slice() {
                    [] => print!(" – |"),
                    all => print!(
                        " {:.0} [{:.0}–{:.0}] |",
                        all[all.len() / 2],
                        all[0],
                        all[all.len() - 1]
                    ),
                }
            }
            println!();
        }
    }

    /// The film: numbered noise frames, generated rather than stored.
    struct Film {
        header: Vec<u8>,
        frames: Vec<u8>,
    }

    impl Film {
        fn new() -> Self {
            let mut frames = Vec::with_capacity(LOOP * FRAME);
            let mut seed = 0x2545_f491_4f6c_dd1d_u64;
            for _ in 0..LOOP {
                frames.extend_from_slice(b"FRAME\n");
                frames.extend((0..FRAME - 6).map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    seed as u8
                }));
            }
            Self {
                header: format!("YUV4MPEG2 W{WIDTH} H{HEIGHT} F24:1 Ip A1:1 C420jpeg\n").into(),
                frames,
            }
        }

        fn size(&self) -> u64 {
            (self.header.len() + (SECONDS * FPS) as usize * FRAME) as u64
        }

        /// What follows `offset`, as much as lies together.
        fn at(&self, offset: u64) -> &[u8] {
            match self.header.get(offset as usize..) {
                Some(rest) if !rest.is_empty() => rest,
                _ => &self.frames[(offset as usize - self.header.len()) % self.frames.len()..],
            }
        }
    }

    /// Serves `/film` by range and `/blob/<bytes>` of anything, over HTTP/1.1.
    async fn serve(film: Arc<Film>, requests: Arc<AtomicU64>) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((connection, _)) = listener.accept().await {
                let (film, requests) = (film.clone(), requests.clone());
                tokio::spawn(async move {
                    let _ = answer(connection, &film, &requests).await;
                });
            }
        });
        address
    }

    async fn answer(
        connection: TcpStream,
        film: &Film,
        requests: &AtomicU64,
    ) -> std::io::Result<()> {
        connection.set_nodelay(true)?;
        let (read, mut write) = connection.into_split();
        let mut lines = BufReader::new(read).lines();
        loop {
            let Some(request) = lines.next_line().await? else {
                return Ok(());
            };
            let mut range = None;
            while let Some(line) = lines.next_line().await? {
                if line.is_empty() {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                    let (start, end) = value.split_once('-').unwrap_or(("0", ""));
                    range = Some((start.parse().unwrap_or(0), end.parse().ok()));
                }
            }
            let path = request.split(' ').nth(1).unwrap_or("/");
            let (size, film_path) = match path.strip_prefix("/blob/") {
                Some(bytes) => (bytes.parse().unwrap_or(0), false),
                None => (film.size(), true),
            };
            if film_path {
                requests.fetch_add(1, Ordering::SeqCst);
            }
            let (start, end): (u64, u64) = range.map_or((0, size - 1), |(start, end)| {
                (start, end.unwrap_or(u64::MAX).min(size - 1))
            });
            let status = if range.is_some() {
                format!("206 Partial Content\r\nContent-Range: bytes {start}-{end}/{size}")
            } else {
                "200 OK".into()
            };
            write
                .write_all(
                    format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nETag: \"film\"\r\n\r\n",
                        end + 1 - start
                    )
                    .as_bytes(),
                )
                .await?;
            let mut offset = start;
            while offset <= end {
                let bytes = film.at(if film_path { offset } else { 1000 });
                let length = bytes.len().min((end + 1 - offset) as usize).min(64 * 1024);
                write.write_all(&bytes[..length]).await?;
                offset += length as u64;
            }
        }
    }

    /// Round trips by when they were sent, in seconds and milliseconds. Lost ones are infinite.
    type Trips = Arc<Mutex<Vec<(f64, f64)>>>;

    /// 60 times a second, a small packet up and a 200-byte answer down.
    async fn game(link: Arc<Link>, began: Instant, trips: Trips) {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = link.udp(server.local_addr().unwrap(), false).await;
        tokio::spawn(async move {
            let mut buffer = [0; 256];
            loop {
                if let Ok((_, from)) = server.recv_from(&mut buffer).await {
                    let _ = server.send_to(&buffer[..200], from).await;
                }
            }
        });
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        socket.connect(address).await.unwrap();
        let (answers, recorded) = (socket.clone(), trips.clone());
        tokio::spawn(async move {
            let mut buffer = [0; 256];
            loop {
                if answers.recv(&mut buffer).await.is_ok() {
                    let index = u64::from_le_bytes(buffer[..8].try_into().unwrap()) as usize;
                    let mut trips = recorded.lock().unwrap();
                    trips[index].1 = (began.elapsed().as_secs_f64() - trips[index].0) * 1000.0;
                }
            }
        });
        let mut ticks = tokio::time::interval(Duration::from_secs_f64(1.0 / 60.0));
        loop {
            ticks.tick().await;
            let index = {
                let mut trips = trips.lock().unwrap();
                trips.push((began.elapsed().as_secs_f64(), f64::INFINITY));
                trips.len() as u64 - 1
            };
            let mut packet = [0; 100];
            packet[..8].copy_from_slice(&index.to_le_bytes());
            let _ = socket.send(&packet).await;
        }
    }

    /// Four party lines a second, echoed by the far end. Returns the path iroh settled on.
    async fn party(link: Arc<Link>, began: Instant, trips: Trips, path: Arc<Mutex<String>>) {
        // On IPv6 loopback only, so iroh finds no way to it from the guest except the link.
        let host = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .clear_ip_transports()
            .bind_addr("[::1]:0")
            .unwrap()
            .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
            .alpns(vec![transport::ALPN.to_vec()])
            .bind()
            .await
            .unwrap();
        let far = link.udp(host.bound_sockets()[0], false).await;
        let invite = transport::Invite {
            addr: iroh::EndpointAddr::new(host.id()).with_ip_addr(far),
            secret: PartySecret::generate().unwrap(),
        };
        tokio::spawn(async move {
            let conn = host.accept().await.unwrap().await.unwrap();
            let (mut send, mut recv) = conn.accept_bi().await.unwrap();
            let mut buffer = [0; 1024];
            while let Ok(Some(length)) = recv.read(&mut buffer).await {
                if send.write_all(&buffer[..length]).await.is_err() {
                    break;
                }
            }
        });
        let (guest, _) = PartyEndpoint::bind_on(None, transport::Network::Loopback)
            .await
            .unwrap();
        let conn = guest.connect(&invite).await.unwrap();
        let (mut send, mut recv) = conn.split();
        let recorded = trips.clone();
        tokio::spawn(async move {
            while let Ok(Some(line)) = recv.recv().await {
                let index: usize = line.parse().unwrap();
                let mut trips = recorded.lock().unwrap();
                trips[index].1 = (began.elapsed().as_secs_f64() - trips[index].0) * 1000.0;
            }
        });
        let mut ticks = tokio::time::interval(Duration::from_millis(250));
        loop {
            ticks.tick().await;
            let index = {
                let mut trips = trips.lock().unwrap();
                trips.push((began.elapsed().as_secs_f64(), f64::INFINITY));
                trips.len() - 1
            };
            if send.send(&index.to_string()).await.is_err() {
                break;
            }
            if let Some(status) = send.path() {
                *path.lock().unwrap() = format!("{:?} {} ms", status.kind, status.rtt.as_millis());
            }
        }
        drop(guest);
    }

    /// What the app asks for as a page opens: chosen sources, artwork and details, and guesses.
    /// Returns how long each kind took to finish, and the largest wait of a single one.
    async fn burst(client: reqwest::Client, port: u16, network: Network) -> [f64; 3] {
        let images = Arc::new(Semaphore::new(6));
        let fetch = |class: Class, bytes: usize, slots: Option<Arc<Semaphore>>| {
            let client = client.clone();
            async move {
                let _turn = class.admit().await;
                let _slot = match &slots {
                    Some(slots) => Some(slots.acquire().await.unwrap()),
                    None => None,
                };
                let response = client
                    .get(format!("http://127.0.0.1:{port}/blob/{bytes}"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.bytes().await.unwrap().len(), bytes);
            }
        };
        let began = Instant::now();
        let group = |priority: Priority, parts: Vec<(usize, bool)>| {
            let class = network.class(priority);
            let work: Vec<_> = parts
                .into_iter()
                .map(|(bytes, image)| fetch(class.clone(), bytes, image.then(|| images.clone())))
                .collect();
            async move {
                futures::future::join_all(work).await;
                began.elapsed().as_secs_f64() * 1000.0
            }
        };
        // Issued the wrong way round: guesses were already under way.
        let guesses = group(
            Priority::Speculative,
            vec![
                (5_000_000, false),
                (5_000_000, false),
                (30_000, false),
                (30_000, false),
            ],
        );
        let visible = group(
            Priority::Visible,
            (0..32)
                .map(|i| {
                    if i < 24 {
                        (100_000, true)
                    } else {
                        (15_000, false)
                    }
                })
                .collect(),
        );
        let chosen = group(Priority::Selected, vec![(40_000, false); 3]);
        let (guesses, visible, chosen) = tokio::join!(guesses, visible, chosen);
        [chosen, visible, guesses]
    }

    struct LocalFetch(reqwest::Client);

    impl MediaFetch for LocalFetch {
        fn fetch(
            &self,
            source: MediaSource,
            request: FetchRequest,
        ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
            let client = self.0.clone();
            Box::pin(async move {
                let response = client
                    .request(request.method, source.as_str())
                    .headers(request.headers)
                    .send()
                    .await
                    .map_err(|_| MediaError::Transport)?;
                Ok(FetchResponse {
                    status: response.status().as_u16(),
                    headers: response.headers().clone(),
                    body: Box::pin(
                        response
                            .bytes_stream()
                            .map(|part| part.map_err(|_| MediaError::Transport)),
                    ),
                    final_source: source,
                })
            })
        }
    }

    fn client(port: u16) -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve("localhost", SocketAddr::from(([127, 0, 0, 1], port)))
            .build()
            .unwrap()
    }

    /// As the app's `NativePlayback` reports it.
    fn need(cache: &panorama_mpv::CacheState) -> Need {
        let enough = cache
            .buffered_seconds
            .is_some_and(|seconds| seconds / cache.playback_speed.max(0.25) >= 6.0);
        if enough && !cache.buffering {
            Need::Healthy
        } else {
            Need::Urgent
        }
    }

    /// `--child <variant> <scenario> <mbps> <queue ms> <cache dir>`.
    fn child(args: &[String]) {
        let mut variant = args[0].split(':');
        let path = variant.next().unwrap();
        let download = variant.next().unwrap_or("uncapped");
        let scheduled = variant.next() == Some("on");
        let dip = args[1] == "dip";
        let mbps: f64 = args[2].parse().unwrap();
        let queue = Duration::from_millis(args[3].parse().unwrap());
        let build = || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
        };
        // The world outside and the app, apart so neither waits for the other's threads.
        let (world, app) = (build(), build());
        let film = Arc::new(Film::new());
        let size = film.size();
        let requests = Arc::new(AtomicU64::new(0));
        let (link, port) = world.block_on(async {
            let link = Link::new(mbps, DELAY, queue);
            let server = serve(film, requests.clone()).await;
            let port = link.tcp(server).await.port();
            (link, port)
        });
        let (games, parties) = (Trips::default(), Trips::default());
        let settled = Arc::new(Mutex::new(String::new()));
        let library = (path != "idle").then(|| {
            Mpv::load_library(Some(Path::new(
                &std::env::var_os("PANORAMA_LIBMPV_DIR").unwrap(),
            )))
            .unwrap()
        });
        let _app = app.enter();
        // Let the party connect and the game settle before the clock starts.
        let began = Instant::now() + Duration::from_secs(2);
        let origin = began - Duration::from_secs(2);
        world.spawn(game(link.clone(), origin, games.clone()));
        world.spawn(party(
            link.clone(),
            origin,
            parties.clone(),
            settled.clone(),
        ));
        std::thread::sleep(began.saturating_duration_since(Instant::now()));

        let network = Network::default();
        let playing: Option<Play> = (scheduled && path != "idle").then(|| network.play());
        let bursts = Arc::new(Mutex::new(vec![None::<[f64; 3]>; BURSTS.len()]));
        if path != "idle" && !dip {
            for (index, at) in BURSTS.into_iter().enumerate() {
                let (network, bursts, client) = (network.clone(), bursts.clone(), client(port));
                app.spawn(async move {
                    tokio::time::sleep(Duration::from_secs_f64(at)).await;
                    let took = burst(client, port, network).await;
                    bursts.lock().unwrap()[index] = Some(took);
                });
            }
        }
        if dip {
            let link = link.clone();
            world.spawn(async move {
                tokio::time::sleep(Duration::from_secs_f64(DIP.0)).await;
                link.set_rate(2.0);
                tokio::time::sleep(Duration::from_secs_f64(DIP.1 - DIP.0)).await;
                link.set_rate(mbps);
            });
        }

        let mut result = json!({});
        if let Some(library) = library {
            let source = MediaSource::new(&format!("http://localhost:{port}/film.y4m")).unwrap();
            let fetch = LocalFetch(client(port));
            let mut proxy = None;
            let (url, session) = if path == "direct" {
                let direct = app.block_on(direct::probe(&fetch, source)).unwrap();
                (direct.source.as_str().to_owned(), None)
            } else {
                let mut options = ProxyOptions::default().with_transfer(match path {
                    "adaptive" => HttpTransfer::Adaptive,
                    "chunked" => HttpTransfer::Chunked,
                    other => panic!("unknown path {other}"),
                });
                options.cache.directory = PathBuf::from(&args[4]);
                options.paced = false;
                match download {
                    "uncapped" => {}
                    "one" => options.connections = 1,
                    "paced" => options.paced = true,
                    other => panic!("unknown download {other}"),
                }
                let proxy = proxy.insert(
                    app.block_on(MediaProxy::with_fetch(options, Arc::new(fetch), None))
                        .unwrap(),
                );
                let session = app.block_on(proxy.create_session(source)).unwrap();
                (session.url.clone(), Some(session))
            };
            // As `Device::mpv` sets them, with the default 60 s cache.
            let mut extra: Vec<(String, String)> = [
                ("vo", "null"),
                ("ao", "null"),
                ("cache-secs", "60"),
                ("cache-pause-wait", "5"),
            ]
            .map(|(name, value)| (name.into(), value.into()))
            .into();
            if path == "direct" {
                extra.extend(
                    panorama_mpv::DIRECT_HTTP_OPTIONS
                        .iter()
                        .map(|&(name, value)| (name.to_owned(), value.to_owned())),
                );
            }
            let mut player = library.create(PlayerOptions { wid: None, extra }).unwrap();
            let events = player.events().unwrap();
            player.load(&url).unwrap();
            let mut plan = vec![];
            if !dip {
                plan = vec![
                    ("seek_back_ms", SEEK_BACK),
                    ("seek_forward_ms", SEEK_FORWARD),
                ];
            }
            let mut seeking = Some(("startup_ms", Instant::now(), 0.0));
            let (mut stalls, mut stall_ms) = (0, 0.0);
            let mut stalled = None::<Instant>;
            let mut sampled = None::<Instant>;
            let mut lowest = f64::INFINITY;
            let mut buffers = vec![];
            while began.elapsed().as_secs_f64() < END {
                if let Some((_, (at, _))) = plan.last()
                    && began.elapsed().as_secs_f64() >= *at
                    && let Some((name, (_, target))) = plan.pop()
                {
                    player.seek(target, SeekMode::Absolute).unwrap();
                    seeking = Some((name, Instant::now(), target));
                    if let Some(playing) = &playing {
                        playing.report(Need::Urgent);
                    }
                }
                let Ok(event) = events.recv_timeout(Duration::from_millis(50)) else {
                    continue;
                };
                match event {
                    PlayerEvent::TimePos(Some(time)) => {
                        if let Some((name, started, target)) = seeking
                            && (target + 0.3..target + 5.0).contains(&time)
                        {
                            result[name] = json!(started.elapsed().as_secs_f64() * 1000.0);
                            seeking = None;
                        }
                    }
                    PlayerEvent::PausedForCache(true) if seeking.is_none() => {
                        stalls += 1;
                        stalled = Some(Instant::now());
                    }
                    PlayerEvent::PausedForCache(false) => {
                        if let Some(started) = stalled.take() {
                            stall_ms += started.elapsed().as_secs_f64() * 1000.0;
                        }
                    }
                    PlayerEvent::DemuxerCacheState(cache)
                        if sampled.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) =>
                    {
                        sampled = Some(Instant::now());
                        let now = began.elapsed().as_secs_f64();
                        let buffered = cache.buffered_seconds.unwrap_or(0.0);
                        if seeking.is_none() && now > 20.0 {
                            lowest = lowest.min(buffered);
                        }
                        buffers.push(buffered.round() as i64);
                        if let Some(playing) = &playing {
                            playing.report(need(&cache));
                        }
                        if let Some(session) = &session {
                            let stats = session.stats();
                            session.set_read_ahead(BufferingSample {
                                now_ms: (now * 1000.0) as u64,
                                buffered_seconds: cache.buffered_seconds,
                                source_mbps: Some(size as f64 * 8.0 / SECONDS / 1e6),
                                download_mbps: stats.download_mbps,
                                transfer_demanded: stats.transfer_demanded,
                                buffering: cache.buffering,
                                paused: cache.paused,
                                playback_speed: cache.playback_speed,
                                throttled: stats.parallel == 0,
                            });
                        }
                    }
                    PlayerEvent::EndFile { reason, .. } => panic!("ended early: {reason:?}"),
                    PlayerEvent::Error(error) => panic!("player error: {error:?}"),
                    _ => {}
                }
            }
            if let Some(started) = stalled {
                stall_ms += started.elapsed().as_secs_f64() * 1000.0;
            }
            assert!(seeking.is_none(), "never got there: {:?} {result}", seeking);
            result["stalls"] = json!(stalls);
            result["stall_ms"] = json!(stall_ms);
            result["lowest_buffer_s"] = json!(lowest);
            result["buffer_by_second"] = json!(buffers);
            result["film_requests"] = json!(requests.load(Ordering::SeqCst));
            let done = player.close();
            let _ = done.recv_timeout(Duration::from_secs(5));
            if let Some(session) = session {
                app.block_on(session.close());
            }
            if let Some(mut proxy) = proxy {
                app.block_on(proxy.close());
            }
        } else {
            std::thread::sleep(Duration::from_secs(15));
        }
        let names = ["opening", "playing", "seeking"];
        for (name, took) in names.into_iter().zip(bursts.lock().unwrap().iter()) {
            if let Some(took) = took {
                for (kind, ms) in ["chosen", "visible", "guesses"].into_iter().zip(took) {
                    result[format!("{kind}_{name}_ms")] = json!(ms);
                }
            }
        }
        let (sent, dropped) = link.totals();
        result["link_mb"] = json!(sent as f64 / 1e6);
        result["link_dropped_mb"] = json!(dropped as f64 / 1e6);
        result["party_path"] = json!(*settled.lock().unwrap());
        // Seconds since the film was opened.
        let windows: &[(&str, &[(f64, f64)])] = if path == "idle" {
            &[("all", &[(0.0, 14.0)])]
        } else if dip {
            &[("all", &[(0.0, 79.0)]), ("steady", &[(20.0, 40.0)])]
        } else {
            &[
                ("all", &[(0.0, 79.0)]),
                ("opening", &[(0.0, 10.0)]),
                ("burst", &[(30.0, 35.0)]),
                ("steady", &[(20.0, 30.0), (38.0, 50.0)]),
                ("seeks", &[(50.0, 55.0), (65.0, 70.0)]),
            ]
        };
        for (kind, trips) in [("game", &games), ("party", &parties)] {
            let trips = trips.lock().unwrap();
            for (window, spans) in windows {
                let mut found: Vec<f64> = trips
                    .iter()
                    .filter(|(at, _)| {
                        let at = at - 2.0;
                        spans.iter().any(|(from, to)| (*from..*to).contains(&at))
                    })
                    .map(|(_, ms)| *ms)
                    .collect();
                let total = found.len();
                found.retain(|ms| ms.is_finite());
                found.sort_by(f64::total_cmp);
                let lost = (total - found.len()) as f64 * 100.0 / total.max(1) as f64;
                let part = |share: f64| found.get((found.len() as f64 * share) as usize).copied();
                result[format!("{kind}_{window}_p50_ms")] = json!(part(0.5));
                result[format!("{kind}_{window}_p95_ms")] = json!(part(0.95));
                result[format!("{kind}_{window}_max_ms")] = json!(found.last());
                result[format!("{kind}_{window}_lost_pct")] = json!(lost);
            }
        }
        println!("RESULT {result}");
        // The party endpoints and servers end with the process.
        std::process::exit(0);
    }
}
