//! Plays an HTTP source through the loopback range proxy into libmpv, and measures startup,
//! seeks, stalls and recovery.
//!
//! The parent generates one raw Y4M clip, serves it from a loopback HTTP/1.1 range server
//! with a per-connection rate limit, and runs every trial in a fresh child process, so
//! each one starts cold. A child opens the source the way the app does (a new `MediaProxy`
//! session with the app's default options, fed buffering samples once a second), then plays
//! it in a null-output libmpv with the app's `cache-secs` and the given `cache-pause-wait`:
//! from the start, a forward seek, a backward seek, and on to a finishing point. Once per
//! trial the server cuts a response off part-way through the file. Each trial must go
//! through the proxy, reach every point after the cut and re-request the cut-off bytes, or
//! the run fails.
//!
//! macOS only. Run from the repository root:
//!
//! ```sh
//! PANORAMA_LIBMPV_DIR=$PWD/target/libmpv cargo run -j2 --release -p panorama-app \
//!     --example http_transport_bench -- --trials 5 --mbps 64
//! ```
//!
//! Options: `--trials N`, `--seconds S` (clip length, at least 30), `--mbps R`
//! (per-connection limit, 0 for none), `--fault drop|close|none` (`close` sends
//! `Connection: close` before cutting), `--pause-wait S` (mpv's `cache-pause-wait`: the app
//! waits 1.5 before a picture and after a seek), `--buffer-mib N` (mpv's forward buffer: the app
//! allows 64 in Balanced for a film the proxy keeps on disk).
//!
//! To compare the wait for a picture with and without preloading, on a real film file and a
//! host as slow to answer as a debrid link:
//!
//! ```sh
//! ... -- --media film.mkv --seconds 7200 --answer 2800 --rtt 80 --mbps 120 --preload 0,1000,5000 --trials 5
//! ```
//!
//! `--seconds` is the film's length, which its bitrate comes from. `--preload MS,...` runs
//! `--trials` for each head start in milliseconds, 0 for none, stops at the first picture and
//! counts from Play. `--answer MS` is what the first request of a trial waits, `--rtt MS` every
//! other, `--start S` where the film resumes.

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("http_transport_bench runs on macOS only");
    std::process::exit(2);
}

#[cfg(target_os = "macos")]
fn main() {
    bench::main();
}

#[cfg(target_os = "macos")]
mod bench {
    use futures::{StreamExt, future::BoxFuture};
    use panorama_core::media::{
        MediaError,
        fetch::{FetchRequest, FetchResponse, MediaFetch, MediaSource},
        policy::BufferingSample,
        proxy::{CHUNK_BYTES, MediaProxy, ProxyOptions},
    };
    use panorama_mpv::{Mpv, PlayerEvent, PlayerOptions, SeekMode};
    use serde_json::{Value, json};
    use std::{
        io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
        net::{Shutdown, SocketAddr, TcpListener, TcpStream},
        path::{Path, PathBuf},
        process::Command,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };

    const WIDTH: usize = 480;
    const HEIGHT: usize = 270;
    const FPS: usize = 30;
    /// The server cuts the first response that crosses this fraction of the file.
    const CUT_AT: f64 = 0.15;
    const BACK_TARGET: f64 = 4.0;
    const FINISH: f64 = 10.0;
    const TRIAL_DEADLINE: Duration = Duration::from_secs(120);

    #[derive(Clone, Copy, PartialEq)]
    enum Fault {
        None,
        Drop,
        Close,
    }

    struct Config {
        trials: usize,
        seconds: usize,
        mbps: f64,
        fault: Fault,
        pause_wait: f64,
        buffer_mib: u32,
        media: Option<PathBuf>,
        answer: Duration,
        rtt: Duration,
        start: f64,
        /// Head starts to compare; empty for the whole trial.
        preload: Vec<u64>,
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.first().map(String::as_str) == Some("--child") {
            return child(&args[1..]);
        }
        const FLAGS: [&str; 11] = [
            "--trials",
            "--seconds",
            "--mbps",
            "--fault",
            "--pause-wait",
            "--buffer-mib",
            "--media",
            "--answer",
            "--rtt",
            "--start",
            "--preload",
        ];
        for pair in args.chunks(2) {
            assert!(
                pair.len() == 2 && FLAGS.contains(&pair[0].as_str()),
                "expected flag-value pairs from {FLAGS:?}, got {pair:?}"
            );
        }
        let value = |name: &str| {
            args.iter()
                .position(|arg| arg == name)
                .and_then(|at| args.get(at + 1))
                .cloned()
        };
        let ms = |name: &str| {
            Duration::from_millis(value(name).map_or(0, |v| v.parse().expect("milliseconds")))
        };
        let config = Config {
            media: value("--media").map(PathBuf::from),
            answer: ms("--answer"),
            rtt: ms("--rtt"),
            start: value("--start").map_or(0.0, |v| v.parse().expect("--start")),
            preload: value("--preload").map_or(vec![], |v| {
                v.split(',')
                    .map(|v| v.parse().expect("--preload"))
                    .collect()
            }),
            trials: value("--trials").map_or(5, |v| v.parse().expect("--trials")),
            seconds: value("--seconds").map_or(40, |v| v.parse().expect("--seconds")),
            mbps: value("--mbps").map_or(64.0, |v| v.parse().expect("--mbps")),
            fault: match value("--fault").as_deref().unwrap_or("drop") {
                "none" => Fault::None,
                "drop" => Fault::Drop,
                "close" => Fault::Close,
                other => panic!("unknown --fault {other}"),
            },
            pause_wait: value("--pause-wait").map_or(1.5, |v| v.parse().expect("--pause-wait")),
            buffer_mib: value("--buffer-mib").map_or(64, |v| v.parse().expect("--buffer-mib")),
        };
        assert!(
            config.media.is_none() || value("--seconds").is_some(),
            "--media needs its length in --seconds, which the bitrate comes from"
        );
        assert!(
            config.start == 0.0 || !config.preload.is_empty(),
            "--start only applies with --preload"
        );
        assert!(config.seconds >= 30, "--seconds must be at least 30");
        assert!(
            (1.0..=10.0).contains(&config.pause_wait),
            "--pause-wait must be 1 to 10 seconds, as the app allows"
        );
        assert!(
            std::env::var_os("PANORAMA_LIBMPV_DIR").is_some(),
            "set PANORAMA_LIBMPV_DIR to the staged libmpv"
        );
        let work = std::env::temp_dir().join(format!("panorama-bench-{}", std::process::id()));
        std::fs::create_dir_all(&work).unwrap();
        let media = config
            .media
            .clone()
            .unwrap_or_else(|| work.join("clip.y4m"));
        let size = match &config.media {
            Some(media) => std::fs::metadata(media).unwrap().len(),
            None => write_clip(&media, config.seconds),
        };
        let server = Server::start(media.clone(), size, &config);
        if !config.preload.is_empty() {
            compare_preload(&config, &server, &work);
            let _ = std::fs::remove_dir_all(&work);
            return;
        }
        let bitrate = size as f64 * 8.0 / config.seconds as f64 / 1e6;
        println!(
            "clip: {WIDTH}x{HEIGHT} Y4M, {}s, {:.0} MB, {bitrate:.1} Mbps; per-connection limit: {}; fault: {}; cache-pause-wait: {} s; buffer: {} MiB; trials: {}",
            config.seconds,
            size as f64 / 1e6,
            if config.mbps > 0.0 {
                format!("{} Mbps", config.mbps)
            } else {
                "none".into()
            },
            match config.fault {
                Fault::None => "none",
                Fault::Drop => "drop",
                Fault::Close => "close",
            },
            config.pause_wait,
            config.buffer_mib,
            config.trials,
        );
        let mut rows: Vec<Value> = Vec::new();
        let mut failures = 0;
        for trial in 0..config.trials {
            server.reset();
            let cache = work.join(format!("cache-{trial}"));
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--child", &server.port.to_string()])
                .arg(&cache)
                .args([config.seconds.to_string(), config.pause_wait.to_string()])
                .arg(config.buffer_mib.to_string())
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&cache);
            let result = String::from_utf8_lossy(&output.stdout)
                .lines()
                .find_map(|line| line.strip_prefix("RESULT "))
                .and_then(|line| serde_json::from_str::<Value>(line).ok());
            let Some(mut result) = result.filter(|_| output.status.success()) else {
                eprintln!(
                    "trial {trial} failed:\n{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                failures += 1;
                continue;
            };
            let log = server.take();
            result["requests"] = json!(log.requests.len());
            result["served_mb"] = json!(log.bytes as f64 / 1e6);
            result["recovery_ms"] = json!(log.recovery_ms());
            result["resumed_at_cut"] = json!(log.resumed_at_cut());
            println!("trial {trial}: {result}");
            if let Err(problem) = check(&result, &log, server.port, config.fault) {
                eprintln!("trial {trial}: {problem}");
                failures += 1;
                continue;
            }
            rows.push(result);
        }
        summarize(&rows, failures);
        let _ = std::fs::remove_dir_all(&work);
        if failures > 0 {
            std::process::exit(1);
        }
    }

    /// The wait from Play to the first picture, for each head start.
    fn compare_preload(config: &Config, server: &Server, work: &Path) {
        println!(
            "answer {} ms, rtt {} ms, {} Mbps, start {} s, {} trials each",
            config.answer.as_millis(),
            config.rtt.as_millis(),
            config.mbps,
            config.start,
            config.trials
        );
        println!("head start    Play to picture, median [min-max]    MB before Play");
        for head_start in &config.preload {
            let (mut waits, mut ahead) = (Vec::new(), 0.0);
            for trial in 0..config.trials {
                server.reset();
                let cache = work.join(format!("cache-{head_start}-{trial}"));
                let output = Command::new(std::env::current_exe().unwrap())
                    .args(["--child", &server.port.to_string()])
                    .arg(&cache)
                    .args([config.seconds.to_string(), config.pause_wait.to_string()])
                    .arg(config.buffer_mib.to_string())
                    .args([head_start.to_string(), config.start.to_string()])
                    .output()
                    .unwrap();
                let _ = std::fs::remove_dir_all(&cache);
                let printed = String::from_utf8_lossy(&output.stdout);
                let result: Value = (printed.lines())
                    .find_map(|line| line.strip_prefix("RESULT "))
                    .and_then(|line| serde_json::from_str(line).ok())
                    .unwrap_or_else(|| panic!("{}", String::from_utf8_lossy(&output.stderr)));
                waits.push(result["playback_restart_ms"].as_f64().expect("a picture"));
                ahead = f64::max(ahead, result["ahead_mb"].as_f64().unwrap_or(0.0));
            }
            waits.sort_by(f64::total_cmp);
            println!(
                "{head_start:>7} ms    {:>6.0} ms [{:.0}-{:.0}]    {ahead:.1}",
                waits[waits.len() / 2],
                waits[0],
                waits[waits.len() - 1]
            );
        }
    }

    /// The trial went through the proxy and made real progress.
    fn check(result: &Value, log: &Log, port: u16, fault: Fault) -> Result<(), String> {
        let from_mpv = log.requests.iter().filter(|r| r.mpv).count();
        let loaded_server = result["loaded_port"].as_u64() == Some(u64::from(port));
        // A request never spans more than one chunk.
        let longest = log
            .requests
            .iter()
            .map(|r| r.end - r.start + 1)
            .max()
            .unwrap_or(0);
        if loaded_server || from_mpv != 0 || log.requests.is_empty() {
            return Err(format!(
                "not proxied: mpv loaded the server={loaded_server}, {from_mpv} requests from libmpv"
            ));
        }
        if longest > CHUNK_BYTES {
            return Err(format!("longest request was {longest} bytes"));
        }
        if fault != Fault::None && log.cut.is_none() {
            return Err("the interruption never happened".into());
        }
        if fault != Fault::None && log.recovery_ms().is_none() {
            return Err("the interrupted range was never requested again".into());
        }
        if result["completed"] != json!(true) {
            return Err(format!("playback did not finish: {result}"));
        }
        Ok(())
    }

    fn summarize(rows: &[Value], failures: usize) {
        let metrics = [
            ("startup_ms", "startup ms"),
            ("playback_restart_ms", "mpv restart ms"),
            ("seek_forward_ms", "fwd seek ms"),
            ("seek_back_ms", "back seek ms"),
            ("stalls", "stalls"),
            ("stall_ms", "stall ms"),
            ("recovery_ms", "cut→resume ms"),
            ("requests", "requests"),
            ("served_mb", "served MB"),
            ("cpu_s", "CPU s"),
            ("max_rss_mb", "max RSS MB"),
        ];
        println!("\nmedian [min–max], n = {} completed trials", rows.len());
        for (key, label) in metrics {
            let mut values: Vec<f64> = rows.iter().filter_map(|row| row[key].as_f64()).collect();
            values.sort_by(f64::total_cmp);
            let cell = match values.as_slice() {
                [] => "–".into(),
                [only] => format!("{only:.1}"),
                all => format!(
                    "{:.1} [{:.1}–{:.1}]",
                    all[all.len() / 2],
                    all[0],
                    all[all.len() - 1]
                ),
            };
            println!("{label:<16}{cell:>26}");
        }
        println!("{} trials passed, {failures} failed", rows.len());
    }

    /// Writes a clip whose frames differ, so no layer can compress or deduplicate it.
    fn write_clip(path: &Path, seconds: usize) -> u64 {
        let mut file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
        writeln!(
            file,
            "YUV4MPEG2 W{WIDTH} H{HEIGHT} F{FPS}:1 Ip A1:1 C420jpeg"
        )
        .unwrap();
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut frame = vec![0_u8; WIDTH * HEIGHT * 3 / 2];
        for _ in 0..seconds * FPS {
            for byte in frame.iter_mut().step_by(61) {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                *byte = seed as u8;
            }
            file.write_all(b"FRAME\n").unwrap();
            file.write_all(&frame).unwrap();
        }
        file.flush().unwrap();
        std::fs::metadata(path).unwrap().len()
    }

    struct Request {
        at: Instant,
        start: u64,
        end: u64,
        mpv: bool,
    }

    #[derive(Default)]
    struct Log {
        requests: Vec<Request>,
        bytes: u64,
        /// When and at which offset a response was cut off.
        cut: Option<(Instant, u64)>,
    }

    impl Log {
        /// Time from the cut to the first request that reads the cut-off bytes again.
        fn recovery_ms(&self) -> Option<f64> {
            let (at, offset) = self.cut?;
            self.requests
                .iter()
                .find(|request| request.at > at && request.start <= offset && offset <= request.end)
                .map(|request| (request.at - at).as_secs_f64() * 1000.0)
        }

        /// Whether that request starts exactly at the first byte that was cut off.
        fn resumed_at_cut(&self) -> Option<bool> {
            let (at, offset) = self.cut?;
            self.requests
                .iter()
                .find(|request| request.at > at && request.start <= offset && offset <= request.end)
                .map(|request| request.start == offset)
        }
    }

    struct Server {
        port: u16,
        log: Arc<Mutex<Log>>,
        armed: Arc<AtomicBool>,
    }

    impl Server {
        fn start(media: PathBuf, size: u64, config: &Config) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let log = Arc::new(Mutex::new(Log::default()));
            let armed = Arc::new(AtomicBool::new(false));
            let shared = Arc::new(Shared {
                media,
                size,
                bytes_per_second: config.mbps * 1e6 / 8.0,
                answer: config.answer,
                rtt: config.rtt,
                fault: config.fault,
                cut_offset: (size as f64 * CUT_AT) as u64,
                log: log.clone(),
                armed: armed.clone(),
            });
            // libmpv may try IPv6 first for `localhost`; serve both.
            let listeners = std::iter::once(listener)
                .chain(TcpListener::bind(("::1", port)).ok())
                .collect::<Vec<_>>();
            for listener in listeners {
                let shared = shared.clone();
                thread::spawn(move || {
                    for connection in listener.incoming().flatten() {
                        let shared = shared.clone();
                        thread::spawn(move || shared.handle(connection));
                    }
                });
            }
            Self { port, log, armed }
        }

        fn reset(&self) {
            *self.log.lock().unwrap() = Log::default();
            self.armed.store(true, Ordering::SeqCst);
        }

        fn take(&self) -> Log {
            self.armed.store(false, Ordering::SeqCst);
            std::mem::take(&mut *self.log.lock().unwrap())
        }
    }

    struct Shared {
        media: PathBuf,
        size: u64,
        bytes_per_second: f64,
        /// What the first request waits, as an addon looks its link up.
        answer: Duration,
        /// What every other request waits.
        rtt: Duration,
        fault: Fault,
        cut_offset: u64,
        log: Arc<Mutex<Log>>,
        armed: Arc<AtomicBool>,
    }

    impl Shared {
        fn handle(&self, connection: TcpStream) {
            let mut reader = BufReader::new(connection.try_clone().unwrap());
            let mut connection = connection;
            let mut file = std::fs::File::open(&self.media).unwrap();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let (mut range, mut mpv, mut close) = (None, false, false);
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(value) = lower.strip_prefix("range: bytes=") {
                        let (start, end) = value.trim().split_once('-').unwrap_or(("0", ""));
                        range = Some((start.parse::<u64>().unwrap(), end.parse::<u64>().ok()));
                    } else if let Some(agent) = lower.strip_prefix("user-agent:") {
                        mpv = agent.contains("mpv") || agent.trim().starts_with("lavf");
                    } else if lower.trim() == "connection: close" {
                        close = true;
                    }
                }
                let (start, end) = match range {
                    Some((start, end)) => (start, end.unwrap_or(u64::MAX).min(self.size - 1)),
                    None => (0, self.size - 1),
                };
                let first = {
                    let mut log = self.log.lock().unwrap();
                    log.requests.push(Request {
                        at: Instant::now(),
                        start,
                        end,
                        mpv,
                    });
                    log.requests.len() == 1
                };
                thread::sleep(if first { self.answer } else { self.rtt });
                let mut head = if start > end {
                    format!(
                        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{}\r\nContent-Length: 0\r\n",
                        self.size
                    )
                } else if range.is_some() {
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\n",
                        self.size
                    )
                } else {
                    "HTTP/1.1 200 OK\r\n".into()
                };
                if start <= end {
                    head += &format!(
                        "Content-Length: {}\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nETag: \"bench\"\r\n",
                        end - start + 1
                    );
                }
                if self.fault == Fault::Close {
                    head += "Connection: close\r\n";
                }
                head += "\r\n";
                if connection.write_all(head.as_bytes()).is_err() {
                    return;
                }
                if start <= end && !self.send(&mut connection, &mut file, start, end) {
                    let _ = connection.shutdown(Shutdown::Both);
                    return;
                }
                if close || self.fault == Fault::Close {
                    return;
                }
            }
        }

        /// Sends `start..=end` at the rate limit; false if the client left or the fault fired.
        fn send(
            &self,
            connection: &mut TcpStream,
            file: &mut std::fs::File,
            start: u64,
            end: u64,
        ) -> bool {
            let began = Instant::now();
            let mut buffer = vec![0_u8; 64 * 1024];
            let mut offset = start;
            file.seek(SeekFrom::Start(start)).unwrap();
            while offset <= end {
                let mut length = (end + 1 - offset).min(buffer.len() as u64);
                let cut = self.fault != Fault::None
                    && offset < self.cut_offset
                    && offset + length >= self.cut_offset
                    && self.armed.load(Ordering::SeqCst);
                if cut {
                    length = self.cut_offset - offset;
                }
                file.read_exact(&mut buffer[..length as usize]).unwrap();
                if connection.write_all(&buffer[..length as usize]).is_err() {
                    return false;
                }
                offset += length;
                self.log.lock().unwrap().bytes += length;
                if cut && self.armed.swap(false, Ordering::SeqCst) {
                    self.log.lock().unwrap().cut = Some((Instant::now(), offset));
                    return false;
                }
                if self.bytes_per_second > 0.0 {
                    let due = (offset - start) as f64 / self.bytes_per_second;
                    if let Some(wait) = Duration::from_secs_f64(due).checked_sub(began.elapsed()) {
                        thread::sleep(wait);
                    }
                }
            }
            true
        }
    }

    /// A plain upstream client for the loopback server, configured as the app's own
    /// (`HttpMediaFetch`) is, minus its refusal of local destinations.
    struct LoopbackFetch(reqwest::Client);

    impl LoopbackFetch {
        fn new(port: u16) -> Self {
            let client = reqwest::Client::builder()
                .no_gzip()
                .no_brotli()
                .no_deflate()
                .no_zstd()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .resolve("localhost", SocketAddr::from(([127, 0, 0, 1], port)))
                .build()
                .unwrap();
            Self(client)
        }
    }

    impl MediaFetch for LoopbackFetch {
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

    #[derive(PartialEq)]
    enum Phase {
        Starting,
        Opening,
        SeekingForward,
        AfterForward,
        SeekingBack,
        Finishing,
    }

    /// One cold trial: `--child <port> <cache dir> <clip seconds> <pause wait> <buffer MiB>`, and
    /// `<head start ms> <start seconds>` to stop at the first picture.
    fn child(args: &[String]) {
        let (port, cache, seconds, pause_wait, buffer_mib) = (
            args[0].parse::<u16>().unwrap(),
            PathBuf::from(&args[1]),
            args[2].parse::<f64>().unwrap(),
            args[3].parse::<f64>().unwrap(),
            args[4].parse::<u32>().unwrap(),
        );
        let preload = (args.get(5)).map(|ms| Duration::from_millis(ms.parse().unwrap()));
        let resume = args.get(6).map_or(0.0, |v| v.parse::<f64>().unwrap());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        // The proxy session spawns its work, as it does under the app's host runtime.
        let _runtime = runtime.enter();
        let library = Mpv::load_library(Some(Path::new(
            &std::env::var_os("PANORAMA_LIBMPV_DIR").unwrap(),
        )))
        .unwrap();
        let source = MediaSource::new(&format!("http://localhost:{port}/clip.y4m")).unwrap();
        let fetch = LoopbackFetch::new(port);
        // The app's default proxy options (`Settings::proxy_options`).
        let mut options = ProxyOptions::default();
        options.cache.directory = cache;
        let mut proxy = runtime
            .block_on(MediaProxy::with_fetch(options, Arc::new(fetch), None))
            .unwrap();
        let mut ahead = 0;
        if let Some(head_start) = preload.filter(|ms| !ms.is_zero()) {
            let warming = runtime
                .block_on(proxy.warm(source.clone(), resume > 0.0))
                .unwrap();
            runtime.spawn(warming);
            thread::sleep(head_start);
            ahead = proxy.cache_stats().disk_bytes;
        }
        let began = Instant::now();
        let session = runtime.block_on(proxy.create_session(source)).unwrap();
        // As `Device::mpv` sets them, with the default 60 s cache.
        let extra = vec![
            ("vo".to_owned(), "null".to_owned()),
            ("ao".to_owned(), "null".to_owned()),
            ("cache-secs".to_owned(), "60".to_owned()),
            ("cache-pause-wait".to_owned(), pause_wait.to_string()),
            ("demuxer-max-bytes".to_owned(), format!("{buffer_mib}MiB")),
        ];
        let mut player = library.create(PlayerOptions { wid: None, extra }).unwrap();
        let events = player.events().unwrap();
        player.load_at(&session.url, Some(resume)).unwrap();

        let forward = (seconds * 0.7).floor();
        let mut phase = Phase::Starting;
        let mut result = json!({
            "loaded_port": url::Url::parse(&session.url).unwrap().port(),
            "completed": false,
        });
        let mut seek_started = began;
        let mut stall_started: Option<Instant> = None;
        let (mut stalls, mut stall_ms, mut furthest) = (0, 0.0, 0.0_f64);
        let mut last_sample = None::<Instant>;
        let ms = |since: Instant| since.elapsed().as_secs_f64() * 1000.0;
        while phase != Phase::Finishing || furthest < FINISH {
            let event = events
                .recv_timeout(TRIAL_DEADLINE.saturating_sub(began.elapsed()))
                .unwrap_or_else(|_| panic!("timed out: {result}"));
            match event {
                PlayerEvent::PlaybackRestart if phase == Phase::Starting => {
                    result["playback_restart_ms"] = json!(ms(began));
                    phase = Phase::Opening;
                    if preload.is_some() {
                        result["ahead_mb"] = json!(ahead as f64 / 1e6);
                        break;
                    }
                }
                PlayerEvent::TimePos(Some(time)) if preload.is_none() => {
                    let seeking = matches!(phase, Phase::SeekingForward | Phase::SeekingBack);
                    if !seeking {
                        furthest = furthest.max(time);
                    }
                    match phase {
                        Phase::Starting | Phase::Opening if time >= 0.5 => {
                            if result.get("startup_ms").is_none() {
                                result["startup_ms"] = json!(ms(began));
                            }
                            phase = Phase::Opening;
                            if time >= 8.0 {
                                player.seek(forward, SeekMode::Absolute).unwrap();
                                seek_started = Instant::now();
                                phase = Phase::SeekingForward;
                            }
                        }
                        Phase::SeekingForward if (forward + 0.5..forward + 3.0).contains(&time) => {
                            result["seek_forward_ms"] = json!(ms(seek_started));
                            phase = Phase::AfterForward;
                        }
                        Phase::AfterForward if time >= forward + 3.0 => {
                            player.seek(BACK_TARGET, SeekMode::Absolute).unwrap();
                            seek_started = Instant::now();
                            phase = Phase::SeekingBack;
                        }
                        Phase::SeekingBack
                            if (BACK_TARGET + 0.5..BACK_TARGET + 3.0).contains(&time) =>
                        {
                            result["seek_back_ms"] = json!(ms(seek_started));
                            furthest = time;
                            phase = Phase::Finishing;
                        }
                        _ => {}
                    }
                }
                PlayerEvent::PausedForCache(true)
                    if matches!(
                        phase,
                        Phase::Opening | Phase::AfterForward | Phase::Finishing
                    ) && result.get("startup_ms").is_some() =>
                {
                    stall_started = Some(Instant::now());
                    stalls += 1;
                }
                PlayerEvent::PausedForCache(false) => {
                    if let Some(started) = stall_started.take() {
                        stall_ms += ms(started);
                    }
                }
                PlayerEvent::DemuxerCacheState(cache) => {
                    // The app feeds the proxy once a second from the same measurements.
                    if last_sample.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
                        last_sample = Some(Instant::now());
                        let stats = session.stats();
                        session.set_read_ahead(BufferingSample {
                            now_ms: began.elapsed().as_millis() as u64,
                            buffered_seconds: cache.buffered_seconds,
                            source_mbps: stats
                                .size_bytes
                                .map(|bytes| bytes as f64 * 8.0 / seconds / 1e6),
                            download_mbps: stats.download_mbps,
                            transfer_demanded: stats.transfer_demanded,
                            buffering: cache.buffering,
                            paused: cache.paused,
                            playback_speed: cache.playback_speed,
                            throttled: stats.parallel == 0,
                        });
                    }
                }
                PlayerEvent::EndFile { reason, .. } => {
                    result["ended"] = json!(format!("{reason:?} at {furthest:.1}s"));
                    break;
                }
                PlayerEvent::Error(error) => {
                    result["ended"] = json!(format!("error {error:?} at {furthest:.1}s"));
                    break;
                }
                _ => {}
            }
        }
        result["completed"] = json!(phase == Phase::Finishing && furthest >= FINISH);
        result["stalls"] = json!(stalls);
        result["stall_ms"] = json!(stall_ms);
        let done = player.close();
        let _ = done.recv_timeout(Duration::from_secs(5));
        runtime.block_on(session.close());
        runtime.block_on(proxy.close());
        let (cpu, rss) = usage();
        result["cpu_s"] = json!(cpu);
        result["max_rss_mb"] = json!(rss as f64 / 1e6);
        println!("RESULT {result}");
    }

    /// CPU seconds and peak resident bytes of this process.
    #[allow(unsafe_code)]
    fn usage() -> (f64, u64) {
        // SAFETY: getrusage fills a zeroed, owned struct for the calling process.
        let usage = unsafe {
            let mut usage = std::mem::zeroed::<libc::rusage>();
            libc::getrusage(libc::RUSAGE_SELF, &mut usage);
            usage
        };
        let seconds = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
        (
            seconds(usage.ru_utime) + seconds(usage.ru_stime),
            usage.ru_maxrss as u64,
        )
    }
}
